"""scripts/split-rs.py: the Rust module splitter (CLEAN-13 M1 T1).

Run: python3 -I -B -m unittest discover -s tests/hr -p 'test_split_rs.py'
"""

import argparse
import contextlib
import importlib.util
import io
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "..", "..", "scripts", "split-rs.py")


def load():
    spec = importlib.util.spec_from_file_location("split_rs", SCRIPT)
    mod = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True
    spec.loader.exec_module(mod)
    return mod


S = load()

HAVE_RUSTFMT = shutil.which("rustfmt") is not None
HAVE_GIT = shutil.which("git") is not None
HAVE_CARGO = shutil.which("cargo") is not None


def run(*argv):
    """Run the CLI in process: (exit code, stdout, stderr)."""
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            code = S.main(list(argv))
        except SystemExit as e:
            code = e.code
    return code, out.getvalue(), err.getvalue()


# A module with everything the splitter has to keep apart: a use block, a macro, a pub(crate) item, a
# helper, a section comment, a raw string and a plain string that span lines, a doc comment, cfg and tokio
# attributes, strings and comments that mention `super::`, an un-rustfmt'd `vec!`, and a nested module.
ENGINE = '''//! Engine.

use std::fmt;

pub fn production() -> u32 {
    1
}

/// The tests.
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    macro_rules! twice {
        ($e:expr) => {
            $e + $e
        };
    }

    const LIMIT: u32 = 3;

    pub(crate) fn shared() -> u32 {
        4
    }

    fn helper() -> u32 {
        super::production() + 1
    }

    // ---- topic a ----

    #[test]
    fn a_one() {
        assert_eq!(helper(), 2);
        let v = vec![
            1,
            2,
        ];
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn a_two() {
        let s = r#"first { "q" }
  stays"#;
        assert!(s.contains('{'));
        let t = "plain
    string }";
        assert!(!t.is_empty());
    }

    /// Doc of b.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn b_one() {
        assert_eq!(twice!(2), 4);
        let p = "super::production"; // super::production in a comment
        let _ = p;
    }

    #[test]
    fn b_two() {
        assert_eq!(super::super::outer(), 7);
        let _ = inner::go();
    }

    mod nested {
        use super::*;

        #[test]
        fn n_one() {
            assert_eq!(super::LIMIT, 3);
        }
    }
}
'''

# The same without pub items, nested modules or anything after the moved items.
SIMPLE = '''use std::fmt;

#[cfg(test)]
mod tests {
    use super::*;

    fn helper() -> u32 {
        super::base() + 1
    }

    // ---- topic ----

    #[test]
    fn one() {
        assert_eq!(helper(), 2);
    }

    #[test]
    fn two() {
        assert_eq!(super::super::base(), 1);
    }
}
'''


class Tmp(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = os.path.realpath(self._tmp.name)

    def p(self, rel):
        return os.path.join(self.root, rel)

    def write(self, rel, text):
        path = self.p(rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(text)
        return path

    def read(self, rel):
        with open(self.p(rel), encoding="utf-8", newline="") as f:
            return f.read()

    def exists(self, rel):
        return os.path.exists(self.p(rel))

    def tree(self):
        snap = {}
        for d, _dirs, files in os.walk(self.root):
            if ".git" in d.split(os.sep):
                continue
            for name in files:
                full = os.path.join(d, name)
                with open(full, encoding="utf-8", newline="") as f:
                    snap[os.path.relpath(full, self.root)] = f.read()
        return snap

    def git(self, *args):
        return subprocess.run(
            ["git", "-C", self.root, *args], check=True, capture_output=True, text=True
        ).stdout.strip()

    def commit_all(self):
        if not os.path.isdir(self.p(".git")):
            self.git("init", "-q", "-b", "main")
            self.git("config", "user.email", "t@example.invalid")
            self.git("config", "user.name", "t")
            self.git("config", "commit.gpgsign", "false")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "base")
        return self.git("rev-parse", "HEAD")

    def items(self, text):
        return S.top_items(text)

    def item(self, text, name):
        for it in self.items(text):
            if it.name == name:
                return it
        raise AssertionError("no item %r in %r" % (name, [i.name for i in self.items(text)]))


class LexerTest(unittest.TestCase):
    def kinds(self, text):
        return [(t.kind, text[t.start : t.end]) for t in S.lex(text) if t.kind != "ws"]

    def assertRoundTrip(self, text):
        self.assertEqual("".join(text[t.start : t.end] for t in S.lex(text)), text)

    def test_raw_string_is_one_token(self):
        src = 'let a = r#"{ "a" }"#; let b = 1;'
        self.assertIn(("str", 'r#"{ "a" }"#'), self.kinds(src))
        self.assertIn(("ident", "b"), self.kinds(src))
        self.assertRoundTrip(src)

    def test_raw_string_any_hash_count(self):
        src = 'x = r###"a "## } "# b"###; y = r"plain \\";'
        kinds = self.kinds(src)
        self.assertIn(("str", 'r###"a "## } "# b"###'), kinds)
        self.assertIn(("str", 'r"plain \\"'), kinds)

    def test_string_with_brace_and_indented_second_line(self):
        src = 'let s = "a }\n    b"; let c = 2;'
        self.assertIn(("str", '"a }\n    b"'), self.kinds(src))
        self.assertRoundTrip(src)

    def test_string_escapes(self):
        src = r'let s = "q\"}\\"; let n = 3;'
        self.assertIn(("str", r'"q\"}\\"'), self.kinds(src))
        self.assertIn(("ident", "n"), self.kinds(src))

    def test_prefixed_strings(self):
        src = 'a = b"x}"; b = br#"y}"#; c = c"z}"; d = cr"w}"; e = b\'}\';'
        kinds = self.kinds(src)
        for text in ('b"x}"', 'br#"y}"#', 'c"z}"', 'cr"w}"'):
            self.assertIn(("str", text), kinds)
        self.assertIn(("char", "b'}'"), kinds)

    def test_nested_block_comment(self):
        src = "a /* x /* y } */ z } */ b"
        kinds = self.kinds(src)
        self.assertEqual(kinds, [("ident", "a"), ("block", "/* x /* y } */ z } */"), ("ident", "b")])

    def test_line_comments(self):
        src = "a // c }\n/// d {\n//! e\nb"
        kinds = self.kinds(src)
        self.assertEqual(
            kinds,
            [("ident", "a"), ("line", "// c }"), ("line", "/// d {"), ("line", "//! e"), ("ident", "b")],
        )

    def test_chars_lifetimes_and_labels(self):
        src = "fn f<'a>(x: &'a str) { let c = '{'; let q = '\\''; let b = b'}'; let u = '\\u{7f}'; 'outer: loop { break 'outer; } }"
        kinds = self.kinds(src)
        for text in ("'{'", "'\\''", "'\\u{7f}'"):
            self.assertIn(("char", text), kinds)
        self.assertIn(("char", "b'}'"), kinds)
        self.assertEqual([t for k, t in kinds if k == "life"], ["'a", "'a", "'outer", "'outer"])
        self.assertRoundTrip(src)

    def test_static_lifetime_and_underscore_char(self):
        src = "let s: &'static str = ''; let c = '_'; let d = 'x';".replace("''", '""')
        kinds = self.kinds(src)
        self.assertIn(("life", "'static"), kinds)
        self.assertIn(("char", "'_'"), kinds)
        self.assertIn(("char", "'x'"), kinds)

    def test_raw_identifier(self):
        src = "let r#type = 1; let r = 2;"
        kinds = self.kinds(src)
        self.assertIn(("ident", "r#type"), kinds)
        self.assertIn(("ident", "r"), kinds)

    def test_punctuation_and_paths(self):
        src = "a::b::<C>()"
        self.assertEqual(
            [t for _, t in self.kinds(src)], ["a", "::", "b", "::", "<", "C", ">", "(", ")"]
        )

    def test_numbers_do_not_eat_ranges(self):
        src = "for i in 0..10 { let x = 1.5e-3 + 2.0f32 + 0xFF_u8 as f32 + 1_000; v.0.max(1); }"
        kinds = self.kinds(src)
        self.assertIn(("num", "0"), kinds)
        self.assertIn(("num", "10"), kinds)
        self.assertIn(("num", "1.5e-3"), kinds)
        self.assertIn(("num", "2.0f32"), kinds)
        self.assertIn(("num", "0xFF_u8"), kinds)
        self.assertRoundTrip(src)

    def test_round_trip_crlf_and_unicode(self):
        src = 'fn é() {\r\n    let s = "ü\r\n  x";\r\n}\r\n'
        self.assertRoundTrip(src)

    def test_unterminated_string_names_the_line(self):
        with self.assertRaises(S.SplitError) as cm:
            S.lex('fn a() {}\nlet s = "open\nrest')
        self.assertEqual(cm.exception.line, 2)

    def test_unterminated_block_comment(self):
        with self.assertRaises(S.SplitError):
            S.lex("a /* never closed")


class ItemsTest(Tmp):
    SRC = '''//! Header.
#![allow(dead_code)]

use std::fmt;

/// A thing.
#[derive(Debug)]
pub struct Thing {
    a: u32,
}

impl Thing {
    fn one(&self) -> u32 {
        1
    }
}

impl Thing {
    fn two(&self) -> u32 {
        2
    }
}

impl fmt::Display for Thing {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{{}}")
    }
}

// ---- section ----
// second line

#[cfg(unix)]
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn t_async() {}

#[test]
fn t_plain() {}

pub(crate) const K: [u8; 3] = [1, 2, 3];
const BRACED: Thing = Thing { a: 1 };
static mut COUNTER: u32 = 0;
type Alias = Vec<u8>;
pub(super) fn visible() {}
struct Unit;
struct Tuple(u32);
enum E {
    A,
    B,
}
trait T {
    fn m(&self);
}
macro_rules! m {
    () => {};
}
thread_local! {
    static X: u32 = 1;
}
mod inline_mod {
    pub fn f() {}
}
mod file_mod;
extern crate alloc;
const fn cf() -> u32 {
    1
}
unsafe impl Send for Thing {}

// trailing one
// trailing two
'''

    def test_kinds_names_and_flags(self):
        items = self.items(self.SRC)
        got = [(i.kind, i.name) for i in items]
        self.assertEqual(
            got,
            [
                ("inner_doc", "//!"),
                ("inner_attr", "#![allow(dead_code)]"),
                ("use", "use std::fmt"),
                ("struct", "Thing"),
                ("impl", "impl Thing"),
                ("impl", "impl Thing#2"),
                ("impl", "impl fmt::Display for Thing"),
                ("fn", "t_async"),
                ("fn", "t_plain"),
                ("const", "K"),
                ("const", "BRACED"),
                ("static", "COUNTER"),
                ("type", "Alias"),
                ("fn", "visible"),
                ("struct", "Unit"),
                ("struct", "Tuple"),
                ("enum", "E"),
                ("trait", "T"),
                ("macro_rules", "m"),
                ("macro_call", "thread_local!"),
                ("mod", "inline_mod"),
                ("modfile", "file_mod"),
                ("extern_crate", "alloc"),
                ("fn", "cf"),
                ("impl", "impl Send for Thing"),
                ("trailing", "<trailing>"),
            ],
        )

    def test_leading_lines_attach_to_the_next_item(self):
        thing = self.item(self.SRC, "Thing")
        lines = self.SRC.split("\n")
        self.assertEqual(lines[thing.first - 1], "/// A thing.")
        self.assertEqual(lines[thing.last - 1], "}")
        self.assertEqual(thing.last - thing.first, 4)
        t_async = self.item(self.SRC, "t_async")
        # the blank-line-separated section comment, then the attributes, then the item
        self.assertEqual(lines[t_async.first - 1], "// ---- section ----")
        self.assertEqual(lines[t_async.last - 1], "async fn t_async() {}")
        self.assertEqual(t_async.last - t_async.first, 5)

    def test_visibility_cfg_and_test_flags(self):
        by = {i.name: i for i in self.items(self.SRC)}
        self.assertTrue(by["t_async"].is_test)
        self.assertEqual(by["t_async"].cfgs, ["cfg(unix)"])
        self.assertTrue(by["t_plain"].is_test)
        self.assertFalse(by["t_plain"].cfgs)
        self.assertEqual(by["K"].vis, "pub(crate)")
        self.assertEqual(by["visible"].vis, "pub(super)")
        self.assertEqual(by["Thing"].vis, "pub")
        self.assertEqual(by["BRACED"].vis, "")
        self.assertFalse(by["Thing"].is_test)

    def test_items_end_at_brace_or_semicolon(self):
        by = {i.name: i for i in self.items(self.SRC)}
        lines = self.SRC.split("\n")
        for name in ("K", "BRACED", "COUNTER", "Alias", "Unit", "Tuple"):
            self.assertEqual(by[name].first, by[name].last, name)
        self.assertEqual(lines[by["E"].last - 1], "}")
        self.assertEqual(lines[by["thread_local!"].last - 1], "}")
        self.assertEqual(lines[by["cf"].last - 1], "}")

    def test_trailing_comments_are_a_pseudo_item(self):
        last = self.items(self.SRC)[-1]
        self.assertEqual(last.kind, "trailing")
        lines = self.SRC.split("\n")
        self.assertEqual(lines[last.first - 1], "// trailing one")
        self.assertEqual(lines[last.last - 1], "// trailing two")

    def test_trailing_comment_on_an_items_last_line_stays_with_it(self):
        src = "fn a() {\n} // end of a\n\nfn b() {}\n"
        a, b = self.items(src)
        self.assertEqual((a.first, a.last), (1, 2))
        self.assertEqual((b.first, b.last), (4, 4))

    def test_extern_blocks_unions_and_qualified_fns(self):
        src = (
            'unsafe extern "C" {\n    fn c_fn();\n}\n\n'
            "union U {\n    a: u32,\n    b: f32,\n}\n\n"
            "pub(in crate::x) async unsafe fn q() {}\n\n"
            "impl<T: Fn() -> u32> Holder<T> where T: Clone {\n    fn f(&self) {}\n}\n\n"
            "pub static GLOBAL: [u8; 2] = [0; 2];\n"
        )
        got = [(i.kind, i.name, i.vis) for i in self.items(src)]
        self.assertEqual(
            got,
            [
                ("extern_block", 'extern "C"', ""),
                ("union", "U", ""),
                ("fn", "q", "pub(in crate::x)"),
                ("impl", "impl<T: Fn() -> u32> Holder<T>", ""),
                ("static", "GLOBAL", "pub"),
            ],
        )

    def test_malformed_sources_are_refused_with_a_line(self):
        for src, line in (
            ("fn a() {}\n\n#[test]\n", 3),
            ("struct S\n", 1),
            ("fn a() {}\nlet x = 1;\n", 2),
        ):
            with self.assertRaises(S.SplitError, msg=src) as cm:
                S.top_items(src, "m.rs")
            self.assertEqual(cm.exception.line, line, src)

    def test_inline_module_body_items(self):
        src = self.SRC
        it = self.item(src, "inline_mod")
        self.assertTrue(it.inline)
        self.assertFalse(self.item(src, "file_mod").inline)

    def test_outline_cli(self):
        path = self.write("engine.rs", ENGINE)
        code, out, err = run("outline", path, "--module", "tests")
        self.assertEqual(code, 0, err)
        self.assertIn("fn a_one [test]", out)
        self.assertIn("fn b_one [test] [cfg(unix)]", out)
        self.assertIn("fn shared [pub(crate)]", out)
        self.assertIn("macro_rules twice", out)
        self.assertIn("mod nested", out)
        self.assertIn("5 tests", out)  # a_one, a_two, b_one, b_two and nested::n_one
        code, out, err = run("outline", path, "--module", "tests::nested")
        self.assertEqual(code, 0, err)
        self.assertIn("fn n_one [test]", out)
        self.assertIn("1 tests", out)

    def test_outline_whole_file(self):
        path = self.write("engine.rs", ENGINE)
        code, out, err = run("outline", path)
        self.assertEqual(code, 0, err)
        self.assertIn("mod tests", out)
        self.assertIn("fn production [pub]", out)

    def test_outline_unknown_module_is_refused(self):
        path = self.write("engine.rs", ENGINE)
        code, out, err = run("outline", path, "--module", "tests::nope")
        self.assertEqual(code, 1)
        self.assertIn("nope", err)


class ExtractTest(Tmp):
    def extract(self, *extra, text=ENGINE):
        path = self.write("engine.rs", text)
        return run("extract", path, "--module", "tests", *extra)

    def test_body_deindented_except_string_interiors(self):
        code, out, err = self.extract("--doc", "Tests of the engine.")
        self.assertEqual(code, 0, err)
        child = self.read("engine/tests.rs")
        self.assertTrue(child.startswith("//! Tests of the engine.\n\nuse super::*;\nuse std::sync::mpsc;\n"))
        # the raw string's second line (two spaces) and the plain string's second line (four spaces)
        self.assertIn('    let s = r#"first { "q" }\n  stays"#;\n', child)
        self.assertIn('    let t = "plain\n    string }";\n', child)
        self.assertIn("\nfn helper() -> u32 {\n    super::production() + 1\n}\n", child)
        self.assertIn("\nmod nested {\n    use super::*;\n", child)
        self.assertTrue(child.endswith("}\n"))
        self.assertNotIn("\n    macro_rules", child)

    def test_declaration_keeps_attributes_and_docs(self):
        code, out, err = self.extract("--doc", "x")
        self.assertEqual(code, 0, err)
        engine = self.read("engine.rs")
        self.assertIn("/// The tests.\n#[cfg(test)]\nmod tests;\n", engine)
        self.assertNotIn("fn helper", engine)
        self.assertTrue(engine.startswith("//! Engine.\n\nuse std::fmt;\n"))

    def test_mod_rs_path(self):
        code, out, err = self.extract("--mod-rs", "--doc", "x")
        self.assertEqual(code, 0, err)
        self.assertTrue(self.exists("engine/tests/mod.rs"))
        self.assertFalse(self.exists("engine/tests.rs"))

    def test_inner_cfg(self):
        code, out, err = self.extract("--inner-cfg", "--doc", "Tests of the engine.")
        self.assertEqual(code, 0, err)
        child = self.read("engine/tests.rs")
        self.assertTrue(child.startswith("//! Tests of the engine.\n#![cfg(test)]\n\nuse super::*;"))

    def test_default_doc_line(self):
        code, out, err = self.extract()
        self.assertEqual(code, 0, err)
        self.assertTrue(self.read("engine/tests.rs").startswith("//! "))

    def test_inner_cfg_needs_a_cfg(self):
        src = "mod plain {\n    pub fn f() {}\n}\n"
        path = self.write("a.rs", src)
        before = self.tree()
        code, out, err = run("extract", path, "--module", "plain", "--inner-cfg")
        self.assertEqual(code, 1)
        self.assertEqual(self.tree(), before)

    def test_lib_rs_mod_rs_and_main_rs_use_their_own_directory(self):
        src = "#[cfg(test)]\nmod tests {\n    fn a() {}\n}\n"
        path = self.write("src/lib.rs", src)
        code, out, err = run("extract", path, "--module", "tests", "--doc", "x")
        self.assertEqual(code, 0, err)
        self.assertTrue(self.exists("src/tests.rs"))
        path = self.write("src/store/mod.rs", src)
        code, out, err = run("extract", path, "--module", "tests", "--mod-rs", "--doc", "x")
        self.assertEqual(code, 0, err)
        self.assertTrue(self.exists("src/store/tests/mod.rs"))

    def test_module_after_macro_rules_keeps_its_place(self):
        src = "macro_rules! m {\n    () => {};\n}\n\n#[cfg(test)]\nmod tests {\n    fn a() {}\n}\n\nfn after() {}\n"
        path = self.write("a.rs", src)
        code, out, err = run("extract", path, "--module", "tests", "--doc", "x")
        self.assertEqual(code, 0, err)
        self.assertEqual(
            self.read("a.rs"),
            "macro_rules! m {\n    () => {};\n}\n\n#[cfg(test)]\nmod tests;\n\nfn after() {}\n",
        )
        self.assertEqual(self.read("a/tests.rs"), "//! x\n\nfn a() {}\n")

    def test_pub_crate_declaration_and_trailing_comment(self):
        src = "pub(crate) mod tests { // the tests\n    fn a() {}\n} // end\n"
        path = self.write("a.rs", src)
        code, out, err = run("extract", path, "--module", "tests", "--doc", "x")
        self.assertEqual(code, 1, "a comment after the opening brace is not line-aligned")
        src = "pub(crate) mod tests {\n    fn a() {}\n} // end\n"
        path = self.write("a.rs", src)
        code, out, err = run("extract", path, "--module", "tests", "--doc", "x")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.read("a.rs"), "pub(crate) mod tests; // end\n")

    def test_crlf_files_keep_their_line_endings(self):
        src = ENGINE.replace("\n", "\r\n")
        path = self.write("engine.rs", src)
        code, out, err = run("extract", path, "--module", "tests", "--inner-cfg", "--doc", "Tests.")
        self.assertEqual(code, 0, err)
        for rel in ("engine.rs", "engine/tests.rs"):
            text = self.read(rel)
            self.assertNotIn("\n", text.replace("\r\n", ""), rel)
        self.assertIn('  stays"#;\r\n', self.read("engine/tests.rs"))
        self.assertEqual(run("selfcheck", path, self.p("engine/tests.rs"))[0], 0)

    def test_refuses_an_existing_target(self):
        path = self.write("engine.rs", ENGINE)
        self.write("engine/tests.rs", "// mine\n")
        before = self.tree()
        code, out, err = run("extract", path, "--module", "tests", "--doc", "x")
        self.assertEqual(code, 1)
        self.assertIn("engine/tests.rs", err)
        self.assertEqual(self.tree(), before)

    def test_refuses_a_path_attribute(self):
        src = '#[path = "elsewhere.rs"]\nmod tests {\n    fn a() {}\n}\n'
        path = self.write("a.rs", src)
        before = self.tree()
        code, out, err = run("extract", path, "--module", "tests", "--doc", "x")
        self.assertEqual(code, 1)
        self.assertIn("path", err)
        self.assertEqual(self.tree(), before)

    def test_refuses_an_unknown_or_file_module(self):
        path = self.write("a.rs", "mod there;\nfn f() {}\n")
        for name in ("missing", "there"):
            code, out, err = run("extract", path, "--module", name, "--doc", "x")
            self.assertEqual(code, 1, name)
            self.assertIn(name, err)

    def test_refuses_a_line_less_indented_than_the_body(self):
        src = "mod tests {\n    fn a() {}\n  fn b() {}\n}\n"
        path = self.write("a.rs", src)
        before = self.tree()
        code, out, err = run("extract", path, "--module", "tests", "--doc", "x")
        self.assertEqual(code, 1)
        self.assertIn("a.rs:3", err)
        self.assertEqual(self.tree(), before)

    def test_dry_run_writes_nothing(self):
        path = self.write("engine.rs", ENGINE)
        before = self.tree()
        code, out, err = run("extract", path, "--module", "tests", "--doc", "x", "--dry-run")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.tree(), before)
        self.assertIn("engine/tests.rs", out)

    def test_selfcheck_round_trips_every_inline_module(self):
        path = self.write("engine.rs", ENGINE)
        code, out, err = run("selfcheck", path)
        self.assertEqual(code, 0, err + out)
        self.assertIn("2 inline modules", out)

    def test_selfcheck_names_unbalanced_braces(self):
        path = self.write("bad.rs", "fn a() {\n    let x = 1;\n\nfn b() {}\n")
        code, out, err = run("selfcheck", path)
        self.assertEqual(code, 1)
        self.assertIn("bad.rs:1", err)


class SplitTest(Tmp):
    def prepare(self, text=ENGINE):
        path = self.write("engine.rs", text)
        code, out, err = run("extract", path, "--module", "tests", "--mod-rs", "--inner-cfg", "--doc", "T.")
        self.assertEqual(code, 0, err)
        return self.p("engine/tests/mod.rs")

    def split(self, *args, text=ENGINE):
        mod = self.prepare(text)
        return mod, run("split", mod, *args)

    def test_span_by_names(self):
        mod, (code, out, err) = self.split("--into", "topic_a", "--span", "a_one..a_two", "--doc", "Topic A.")
        self.assertEqual(code, 0, err)
        topic = self.read("engine/tests/topic_a.rs")
        self.assertTrue(topic.startswith("//! Topic A.\n\nuse super::*;\n\n// ---- topic a ----\n\n#[test]\nfn a_one() {"))
        self.assertIn("\n}\n\n#[test]\nfn a_two() {\n", topic)
        self.assertIn('    let s = r#"first { "q" }\n  stays"#;\n', topic)
        self.assertTrue(topic.endswith("}\n"))
        parent = self.read("engine/tests/mod.rs")
        self.assertNotIn("fn a_one", parent)
        self.assertNotIn("fn a_two", parent)
        self.assertNotIn("topic a", parent)
        self.assertIn("fn helper", parent)
        self.assertIn("fn b_one", parent)
        # mod line last, after the nested module's closing brace, one blank line between
        self.assertTrue(parent.endswith("    }\n}\n\nmod topic_a;\n"), parent[-80:])
        self.assertNotIn("\n\n\n", parent)

    def test_span_by_lines(self):
        mod = self.prepare()
        items = {i.name: i for i in S.top_items(self.read("engine/tests/mod.rs"))}
        first = "L%d-%d" % (items["b_one"].first, items["b_one"].last)
        code, out, err = run("split", mod, "--into", "topic_b", "--span", first + "..b_two", "--doc", "B.")
        self.assertEqual(code, 0, err)
        topic = self.read("engine/tests/topic_b.rs")
        self.assertIn("/// Doc of b.\n#[cfg(unix)]\n#[tokio::test(flavor = \"current_thread\")]\nasync fn b_one() {", topic)
        self.assertIn("fn b_two()", topic)
        self.assertNotIn("fn b_one", self.read("engine/tests/mod.rs"))

    def test_item_flags_move_single_items(self):
        mod = self.prepare()
        code, out, err = run("split", mod, "--into", "pair", "--item", "a_two", "--item", "b_two", "--doc", "P.")
        self.assertEqual(code, 0, err)
        topic = self.read("engine/tests/pair.rs")
        self.assertLess(topic.index("fn a_two"), topic.index("fn b_two"))
        self.assertIn("fn a_one", self.read("engine/tests/mod.rs"))

    def test_use_macro_and_pub_items_in_a_span_are_kept_and_reported(self):
        mod = self.prepare()
        items = {i.name: i for i in S.top_items(self.read("engine/tests/mod.rs"))}
        use_ref = "L%d-%d" % (items["use super::*"].first, items["use super::*"].last)
        code, out, err = run("split", mod, "--into", "all", "--span", use_ref + "..a_two", "--doc", "All.")
        self.assertEqual(code, 0, err)
        parent = self.read("engine/tests/mod.rs")
        self.assertIn("use super::*;\nuse std::sync::mpsc;\n", parent)
        self.assertIn("macro_rules! twice {", parent)
        self.assertIn("pub(crate) fn shared()", parent)
        self.assertNotIn("const LIMIT", parent)
        topic = self.read("engine/tests/all.rs")
        self.assertIn("const LIMIT: u32 = 3;", topic)
        self.assertNotIn("macro_rules", topic)
        self.assertNotIn("fn shared", topic)
        for name in ("use super::*", "use std::sync::mpsc", "twice", "shared"):
            self.assertIn(name, out.split("kept", 1)[1], name)
        # the macro stays before the mod lines
        self.assertLess(parent.index("macro_rules! twice"), parent.index("mod all;"))

    def test_super_paths_are_rewritten_in_code_tokens_only(self):
        mod, (code, out, err) = self.split(
            "--into", "ab", "--span", "helper..b_two", "--doc", "AB."
        )
        self.assertEqual(code, 0, err)
        topic = self.read("engine/tests/ab.rs")
        self.assertIn("super::super::production() + 1", topic)
        self.assertIn("super::super::super::outer()", topic)
        self.assertIn('let p = "super::production"; // super::production in a comment', topic)

    def test_rewrite_down_and_up_directly(self):
        src = (
            "fn f() {\n"
            "    let _ = super::X;\n"
            "    let _ = super::super::Y;\n"
            '    let s = "super::X"; // super::X\n'
            "    /* super::X */\n"
            "    pub(super) struct Z;\n"
            "    use super::*;\n"
            "    let _ = a::super::Q;\n"
            "}\n"
        )
        down = S.rewrite_down(src)
        self.assertEqual(
            down,
            "fn f() {\n"
            "    let _ = super::super::X;\n"
            "    let _ = super::super::super::Y;\n"
            '    let s = "super::X"; // super::X\n'
            "    /* super::X */\n"
            "    pub(super) struct Z;\n"
            "    use super::super::*;\n"
            "    let _ = a::super::Q;\n"
            "}\n",
        )
        self.assertEqual(S.rewrite_up(down), src)
        self.assertEqual(S.rewrite_up("let _ = super::X;"), "let _ = self::X;")

    def test_doc_comment_text_stays(self):
        src = "/// See [`super::dispatch_fake`].\nfn f() {\n    super::g();\n}\n"
        self.assertEqual(
            S.rewrite_down(src), "/// See [`super::dispatch_fake`].\nfn f() {\n    super::super::g();\n}\n"
        )

    def test_dry_run_prints_and_writes_nothing(self):
        mod = self.prepare()
        before = self.tree()
        code, out, err = run("split", mod, "--into", "topic_a", "--span", "a_one..a_two", "--dry-run")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.tree(), before)
        self.assertIn("topic_a.rs", out)

    def test_append_adds_to_an_existing_topic(self):
        mod = self.prepare()
        code, out, err = run("split", mod, "--into", "topic", "--item", "a_one", "--doc", "T.")
        self.assertEqual(code, 0, err)
        before = self.tree()
        code, out, err = run("split", mod, "--into", "topic", "--item", "a_two")
        self.assertEqual(code, 1)
        self.assertEqual(self.tree(), before)
        code, out, err = run("split", mod, "--into", "topic", "--item", "a_two", "--append")
        self.assertEqual(code, 0, err)
        topic = self.read("engine/tests/topic.rs")
        self.assertLess(topic.index("fn a_one"), topic.index("fn a_two"))
        self.assertEqual(topic.count("use super::*;"), 1)
        self.assertEqual(self.read("engine/tests/mod.rs").count("mod topic;"), 1)

    def test_refuses_a_topic_named_like_an_item(self):
        mod = self.prepare()
        before = self.tree()
        code, out, err = run("split", mod, "--into", "helper", "--item", "a_one")
        self.assertEqual(code, 1)
        self.assertIn("helper", err)
        self.assertEqual(self.tree(), before)

    def test_refuses_a_topic_a_use_imports(self):
        mod = self.prepare()
        before = self.tree()
        code, out, err = run("split", mod, "--into", "mpsc", "--item", "a_one")
        self.assertEqual(code, 1)
        self.assertIn("mpsc", err)
        self.assertEqual(self.tree(), before)

    def test_refuses_a_topic_that_is_a_path_head(self):
        mod = self.prepare()
        before = self.tree()
        code, out, err = run("split", mod, "--into", "inner", "--item", "a_one")
        self.assertEqual(code, 1)
        self.assertIn("inner", err)
        self.assertEqual(self.tree(), before)

    def test_refuses_unknown_and_reversed_spans(self):
        mod = self.prepare()
        before = self.tree()
        code, out, err = run("split", mod, "--into", "t", "--span", "a_one..nope")
        self.assertEqual(code, 1)
        self.assertIn("nope", err)
        code, out, err = run("split", mod, "--into", "t", "--span", "b_two..a_one")
        self.assertEqual(code, 1)
        self.assertIn("reversed", err)
        code, out, err = run("split", mod, "--into", "t", "--item", "nope")
        self.assertEqual(code, 1)
        code, out, err = run("split", mod, "--into", "t", "--item", "twice")
        self.assertEqual(code, 1, "a macro_rules! cannot be named as an item to move")
        self.assertEqual(self.tree(), before)

    def test_a_span_of_kept_items_only_is_refused(self):
        mod = self.prepare()
        before = self.tree()
        code, out, err = run("split", mod, "--into", "t", "--span", "twice..twice")
        self.assertEqual(code, 1)
        self.assertEqual(self.tree(), before)

    def test_blank_runs_collapse_at_the_seam(self):
        mod = self.prepare()
        code, out, err = run("split", mod, "--into", "t", "--item", "helper", "--item", "a_two")
        self.assertEqual(code, 0, err)
        parent = self.read("engine/tests/mod.rs")
        self.assertNotIn("\n\n\n", parent)
        self.assertIn("}\n\n// ---- topic a ----\n\n#[test]\nfn a_one", parent)

    def test_mod_line_joins_an_existing_mod_group(self):
        mod = self.prepare(SIMPLE)
        self.assertEqual(run("split", mod, "--into", "x", "--item", "one", "--doc", "X.")[0], 0)
        self.assertEqual(run("split", mod, "--into", "y", "--item", "two", "--doc", "Y.")[0], 0)
        self.assertTrue(self.read("engine/tests/mod.rs").endswith("}\n\nmod x;\nmod y;\n"))


class HoistTest(Tmp):
    def test_hoist_undoes_split_byte_for_byte(self):
        path = self.write("engine.rs", SIMPLE)
        self.assertEqual(run("extract", path, "--module", "tests", "--mod-rs", "--doc", "T.")[0], 0)
        mod = self.p("engine/tests/mod.rs")
        before = self.read("engine/tests/mod.rs")
        code, out, err = run("split", mod, "--into", "topic", "--span", "one..two", "--doc", "X.")
        self.assertEqual(code, 0, err)
        self.assertIn("super::super::super::base()", self.read("engine/tests/topic.rs"))
        topic = self.p("engine/tests/topic.rs")
        code, out, err = run("hoist", topic, "--item", "one", "--item", "two")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.read("engine/tests/mod.rs"), before + "\nmod topic;\n")
        self.assertEqual(self.read("engine/tests/topic.rs"), "//! X.\n\nuse super::*;\n")

    def test_hoist_into_a_sibling_parent_file(self):
        self.write("engine.rs", "fn a() {}\n\nmod walk;\n")
        self.write("engine/walk.rs", "//! Walk.\n\nuse super::*;\n\nfn b() {\n    super::a();\n}\n")
        code, out, err = run("hoist", self.p("engine/walk.rs"), "--item", "b")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.read("engine.rs"), "fn a() {}\n\nfn b() {\n    self::a();\n}\n\nmod walk;\n")

    def test_hoist_refuses_unknown_and_unmovable_items(self):
        self.write("engine.rs", "mod walk;\n")
        walk = self.write("engine/walk.rs", "use super::*;\n\nfn b() {}\n")
        before = self.tree()
        self.assertEqual(run("hoist", walk, "--item", "nope")[0], 1)
        self.assertEqual(run("hoist", walk, "--item", "use super::*")[0], 1)
        self.assertEqual(self.tree(), before)

    def test_hoist_needs_a_parent_file(self):
        walk = self.write("orphan/walk.rs", "fn b() {}\n")
        code, out, err = run("hoist", walk, "--item", "b")
        self.assertEqual(code, 1)
        self.assertIn("parent", err)


@unittest.skipUnless(HAVE_GIT and HAVE_RUSTFMT, "needs git and rustfmt")
class VerifyTest(Tmp):
    def pipeline(self, extra=None, rel="engine.rs", source=ENGINE):
        """Commit `source` as `rel`, then extract, split twice (and whatever extra does): return the base commit."""
        path = self.write(rel, source)
        base = self.commit_all()
        self.assertEqual(
            run("extract", path, "--module", "tests", "--mod-rs", "--inner-cfg", "--doc", "T.")[0], 0
        )
        mod = self.p(os.path.splitext(rel)[0] + "/tests/mod.rs")
        self.assertEqual(run("split", mod, "--into", "topic_a", "--span", "a_one..a_two", "--doc", "A.")[0], 0)
        self.assertEqual(run("split", mod, "--into", "topic_b", "--span", "b_one..b_two", "--doc", "B.")[0], 0)
        self.assertEqual(run("extract", mod, "--module", "nested", "--doc", "N.")[0], 0)
        if extra:
            extra()
        return base

    def verify(self, base, *more):
        return run("verify", "--base", base, "--no-cargo", *more, self.p("engine.rs"))

    def test_passes_on_extract_split_and_hoist(self):
        def hoist():
            self.assertEqual(
                run("hoist", self.p("engine/tests/topic_b.rs"), "--item", "b_two")[0], 0
            )

        base = self.pipeline(hoist)
        code, out, err = self.verify(base)
        self.assertEqual(code, 0, out + err)
        self.assertIn("engine/tests/topic_a.rs", out)
        self.assertIn("5/5", out)
        self.assertIn("verify ok", out)

    def test_passes_after_rustfmt_rewrapped_the_moved_files(self):
        base = self.pipeline()
        self.assertEqual(
            subprocess.run(
                ["rustfmt", "--edition", "2024", self.p("engine/tests/mod.rs")], capture_output=True
            ).returncode,
            0,
        )
        self.assertNotIn("vec![\n", self.read("engine/tests/topic_a.rs"))
        code, out, err = self.verify(base)
        self.assertEqual(code, 0, out + err)

    def fails_after(self, base, rel, old, new):
        text = self.read(rel)
        self.assertEqual(text.count(old), 1, (rel, old))
        self.write(rel, text.replace(old, new))
        code, out, err = self.verify(base)
        self.assertEqual(code, 1, out + err)
        return out + err

    def test_fails_on_one_changed_token(self):
        base = self.pipeline()
        report = self.fails_after(base, "engine/tests/topic_a.rs", "assert_eq!(helper(), 2);", "assert_eq!(helper(), 3);")
        self.assertIn("-    assert_eq!(helper(), 2);", report)
        self.assertIn("+    assert_eq!(helper(), 3);", report)

    def test_fails_on_one_changed_byte_in_a_multi_line_string(self):
        base = self.pipeline()
        self.fails_after(base, "engine/tests/topic_a.rs", '{ "q" }\n  stays', '{ "q" }\n   stays')

    def test_fails_when_a_string_was_de_indented_with_the_code(self):
        base = self.pipeline()
        self.fails_after(base, "engine/tests/topic_a.rs", 'let t = "plain\n    string }";', 'let t = "plain\nstring }";')

    def test_fails_on_a_dropped_test(self):
        base = self.pipeline()
        text = self.read("engine/tests/topic_a.rs")
        start = text.index("#[test]\nfn a_two()")
        self.write("engine/tests/topic_a.rs", text[:start].rstrip("\n") + "\n")
        code, out, err = self.verify(base)
        self.assertEqual(code, 1, out + err)
        self.assertIn("a_two", out + err)

    def test_fails_on_a_changed_cfg_of_a_moved_item(self):
        base = self.pipeline()
        self.fails_after(base, "engine/tests/topic_b.rs", "#[cfg(unix)]", "#[cfg(windows)]")

    def test_fails_on_a_changed_module_header(self):
        base = self.pipeline()
        self.fails_after(base, "engine.rs", "#[cfg(test)]\nmod tests;", "#[cfg(any(test))]\nmod tests;")

    def test_fails_when_a_super_chain_was_not_rewritten(self):
        base = self.pipeline()
        self.fails_after(
            base, "engine/tests/topic_b.rs", "super::super::super::outer()", "super::super::outer()"
        )

    def test_fails_on_a_changed_nested_module_header(self):
        base = self.pipeline()
        self.fails_after(base, "engine/tests/mod.rs", "mod nested;", "pub mod nested;")

    def test_fails_when_a_new_module_declaration_carries_a_platform_cfg(self):
        # a cfg that is false on the host takes the module's tests out of the build: the static lists
        # still match, so only the cfg on the new `mod x;` shows it
        base = self.pipeline()
        original = self.read("engine/tests/mod.rs")
        for cfg in ("#[cfg(windows)]", "#[cfg(any())]", "#[cfg(not(test))]"):
            with self.subTest(cfg=cfg):
                self.write("engine/tests/mod.rs", original)
                report = self.fails_after(base, "engine/tests/mod.rs", "mod topic_a;", cfg + "\nmod topic_a;")
                self.assertIn("topic_a", report)
                self.assertIn(cfg[2:-1], report)

    def test_fails_when_a_new_module_file_carries_a_platform_inner_cfg(self):
        base = self.pipeline()
        report = self.fails_after(
            base, "engine/tests/topic_a.rs", "use super::*;", "#![cfg(windows)]\n\nuse super::*;"
        )
        self.assertIn("topic_a", report)

    def test_a_new_module_may_carry_test_and_the_cfg_of_an_ancestor(self):
        source = ENGINE.replace("#[cfg(test)]\nmod tests {", '#[cfg(all(test, feature = "x"))]\nmod tests {')
        self.assertNotEqual(source, ENGINE)
        base = self.pipeline(source=source)
        text = self.read("engine/tests/mod.rs")
        # the declaration repeats the ancestor's cfg, the second repeats `test`
        text = text.replace("mod topic_a;", '#[cfg(all(test, feature = "x"))]\nmod topic_a;')
        text = text.replace("mod topic_b;", "#[cfg(test)]\nmod topic_b;")
        self.write("engine/tests/mod.rs", text)
        self.write(
            "engine/tests/topic_b.rs",
            self.read("engine/tests/topic_b.rs").replace(
                "use super::*;", '#![cfg(all(test, feature = "x"))]\n\nuse super::*;', 1
            ),
        )
        self.write(
            "engine/tests/topic_a.rs",
            self.read("engine/tests/topic_a.rs").replace("use super::*;", "#![cfg(test)]\n\nuse super::*;", 1),
        )
        code, out, err = self.verify(base)
        self.assertEqual(code, 0, out + err)

    def test_fails_when_a_new_module_declaration_carries_a_feature_cfg(self):
        base = self.pipeline()
        report = self.fails_after(base, "engine/tests/mod.rs", "mod topic_a;", '#[cfg(feature = "x")]\nmod topic_a;')
        self.assertIn("topic_a", report)
        self.assertIn('feature = "x"', report)

    def test_fails_when_a_new_module_file_carries_a_feature_inner_cfg(self):
        base = self.pipeline()
        report = self.fails_after(
            base, "engine/tests/topic_a.rs", "use super::*;", '#![cfg(feature = "x")]\n\nuse super::*;'
        )
        self.assertIn("topic_a", report)

    def test_fails_when_an_existing_module_gains_an_inner_cfg_it_did_not_have(self):
        base = self.pipeline()
        report = self.fails_after(
            base, "engine/tests/mod.rs", "#![cfg(test)]\n", '#![cfg(test)]\n#![cfg(feature = "x")]\n'
        )
        self.assertIn('feature = "x"', report)

    # -- items are paired with their module -------------------------------------------------------------

    SHARED = "pub(crate) fn shared() -> u32 {\n    4\n}\n\n"

    def move_shared(self, dest):
        """Cut `shared` out of tests/mod.rs and append it to `dest`."""
        mod = self.read("engine/tests/mod.rs")
        self.assertEqual(mod.count(self.SHARED), 1)
        self.write("engine/tests/mod.rs", mod.replace(self.SHARED, ""))
        self.write(dest, self.read(dest).rstrip("\n") + "\n\n" + self.SHARED.rstrip("\n") + "\n")

    def assertRefused(self, base, *needles, more=()):
        code, out, err = self.verify(base, *more)
        self.assertEqual(code, 1, out + err)
        for needle in needles:
            self.assertIn(needle, out + err)
        return out + err

    def test_fails_when_a_helper_leaves_its_module_for_the_production_one(self):
        base = self.pipeline()
        self.move_shared("engine.rs")
        self.assertRefused(base, "shared")

    def test_fails_when_a_helper_moves_into_a_child_module_that_existed_at_the_base(self):
        base = self.pipeline()
        self.move_shared("engine/tests/nested.rs")
        self.assertRefused(base, "shared")

    def test_fails_when_a_helper_moves_to_a_sibling_topic(self):
        source = ENGINE.replace(
            "        #[test]\n        fn n_one() {",
            "        fn deep() -> u32 {\n            9\n        }\n\n        #[test]\n        fn n_one() {",
        )
        self.assertNotEqual(source, ENGINE)
        base = self.pipeline(source=source)
        block = "fn deep() -> u32 {\n    9\n}\n"
        nested = self.read("engine/tests/nested.rs")
        self.assertEqual(nested.count(block + "\n"), 1)
        self.write("engine/tests/nested.rs", nested.replace(block + "\n", ""))
        topic = self.read("engine/tests/topic_a.rs")
        self.write("engine/tests/topic_a.rs", topic.rstrip("\n") + "\n\n" + block)
        self.assertRefused(base, "deep")

    def test_a_helper_may_move_into_a_new_topic(self):
        base = self.pipeline()
        self.move_shared("engine/tests/topic_a.rs")
        code, out, err = self.verify(base)
        self.assertEqual(code, 0, out + err)

    # -- `use` lines ---------------------------------------------------------------------------------------

    def test_fails_when_a_use_line_of_an_existing_module_is_dropped(self):
        base = self.pipeline()
        report = self.fails_after(base, "engine/tests/mod.rs", "use std::sync::mpsc;\n", "")
        self.assertIn("mpsc", report)

    def test_fails_when_a_use_line_is_added_to_an_existing_module(self):
        base = self.pipeline()
        report = self.fails_after(
            base, "engine/tests/mod.rs", "use std::sync::mpsc;\n", "use std::sync::mpsc;\nuse std::collections::HashMap;\n"
        )
        self.assertIn("HashMap", report)

    def test_fails_when_the_root_module_loses_a_use_line(self):
        base = self.pipeline()
        self.fails_after(base, "engine.rs", "use std::fmt;\n", "")

    def test_a_glob_of_a_new_child_module_may_be_added(self):
        base = self.pipeline()
        text = self.read("engine/tests/mod.rs")
        self.write("engine/tests/mod.rs", text.replace("use std::sync::mpsc;\n", "use std::sync::mpsc;\nuse topic_a::*;\n"))
        code, out, err = self.verify(base)
        self.assertEqual(code, 0, out + err)

    def test_a_glob_of_a_child_module_that_existed_at_the_base_is_refused(self):
        base = self.pipeline()
        self.fails_after(base, "engine/tests/mod.rs", "use std::sync::mpsc;\n", "use std::sync::mpsc;\nuse nested::*;\n")

    def test_fails_when_a_new_module_carries_more_than_the_super_glob(self):
        base = self.pipeline()
        report = self.fails_after(
            base, "engine/tests/topic_a.rs", "use super::*;", "use super::*;\nuse std::collections::HashMap;"
        )
        self.assertIn("topic_a", report)
        self.assertIn("HashMap", report)
        self.assertIn("--allow-use", report)

    def test_allow_use_admits_the_use_lines_of_new_modules_and_names_them(self):
        base = self.pipeline()
        self.write(
            "engine/tests/topic_a.rs",
            self.read("engine/tests/topic_a.rs").replace(
                "use super::*;", "use super::*;\nuse std::collections::HashMap;", 1
            ),
        )
        code, out, err = self.verify(base, "--allow-use")
        self.assertEqual(code, 0, out + err)
        self.assertIn("HashMap", out)
        self.assertIn("topic_a", out)

    # -- a moved helper must not be resolved by a same-named glob import -----------------------------------

    def shadow_pipeline(self):
        """ENGINE with `a_one` calling `shared()`, which `use super::*;` reaches from tests/mod.rs."""
        source = ENGINE.replace(
            "        assert_eq!(helper(), 2);\n        let v",
            "        assert_eq!(helper(), 2);\n        let _ = shared();\n        let v",
        )
        self.assertNotEqual(source, ENGINE)
        return self.pipeline(source=source)

    def test_fails_when_a_moved_helper_is_used_bare_in_a_file_that_neither_defines_nor_imports_it(self):
        base = self.shadow_pipeline()
        self.move_shared("engine/tests/topic_b.rs")
        report = self.assertRefused(base, "shared", "topic_a")
        self.assertIn("topic_b", report)

    def test_a_moved_helper_may_be_used_bare_where_it_now_lives(self):
        base = self.shadow_pipeline()
        self.move_shared("engine/tests/topic_a.rs")
        code, out, err = self.verify(base)
        self.assertEqual(code, 0, out + err)

    def test_a_name_used_in_a_module_the_helper_never_came_from_is_no_caller(self):
        source = ENGINE.replace(
            "pub fn production() -> u32 {\n    1\n}\n",
            "pub fn production() -> u32 {\n    1\n}\n\nfn prod(shared: u32) -> u32 {\n    shared\n}\n",
        )
        self.assertNotEqual(source, ENGINE)
        base = self.pipeline(source=source)
        self.move_shared("engine/tests/topic_a.rs")
        code, out, err = self.verify(base)
        self.assertEqual(code, 0, out + err)

    def test_a_glob_of_the_new_module_in_its_parent_reaches_the_siblings(self):
        base = self.shadow_pipeline()
        self.move_shared("engine/tests/topic_b.rs")
        text = self.read("engine/tests/mod.rs")
        self.write("engine/tests/mod.rs", text.replace("use std::sync::mpsc;\n", "use std::sync::mpsc;\nuse topic_b::*;\n"))
        code, out, err = self.verify(base)
        self.assertEqual(code, 0, out + err)

    def assertImportAdmitted(self, use):
        base = self.shadow_pipeline()
        self.move_shared("engine/tests/topic_b.rs")
        self.write(
            "engine/tests/topic_a.rs",
            self.read("engine/tests/topic_a.rs").replace("use super::*;", "use super::*;\n" + use, 1),
        )
        code, out, err = self.verify(base, "--allow-use")
        self.assertEqual(code, 0, out + err)

    def test_a_moved_helper_may_be_imported_by_name(self):
        self.assertImportAdmitted("use super::topic_b::shared;")

    def test_a_moved_helper_may_be_imported_in_a_use_group(self):
        self.assertImportAdmitted("use super::topic_b::{shared};")

    def test_a_moved_helper_may_be_imported_by_a_glob_of_its_module(self):
        self.assertImportAdmitted("use super::topic_b::*;")

    # -- inner attributes ----------------------------------------------------------------------------------

    INNER = ENGINE.replace("mod tests {\n    use super::*;", "mod tests {\n    #![allow(dead_code)]\n\n    use super::*;")

    def test_fails_when_a_new_module_carries_an_inner_attribute(self):
        base = self.pipeline()
        report = self.fails_after(
            base, "engine/tests/topic_a.rs", "use super::*;", "#![allow(dead_code)]\n\nuse super::*;"
        )
        self.assertIn("topic_a", report)
        self.assertIn("allow(dead_code)", report)

    def test_inner_attributes_of_an_existing_module_must_stay_as_they_were(self):
        self.assertNotEqual(self.INNER, ENGINE)
        base = self.pipeline(source=self.INNER)
        code, out, err = self.verify(base)
        self.assertEqual(code, 0, out + err)
        text = self.read("engine/tests/mod.rs")
        self.assertEqual(text.count("#![allow(dead_code)]\n"), 1, text)
        self.write("engine/tests/mod.rs", text.replace("#![allow(dead_code)]\n", "#![allow(unused)]\n"))
        report = self.assertRefused(base)
        self.assertIn("allow(unused)", report)
        self.write("engine/tests/mod.rs", text.replace("#![allow(dead_code)]\n", ""))
        self.assertRefused(base, "allow(dead_code)")

    def test_an_inner_attribute_added_to_an_existing_module_is_refused(self):
        base = self.pipeline()
        report = self.fails_after(
            base, "engine/tests/mod.rs", "#![cfg(test)]\n", "#![cfg(test)]\n#![allow(dead_code)]\n"
        )
        self.assertIn("allow(dead_code)", report)

    def cargo_verify(self, base, listed):
        """verify_file in cargo mode with `cargo test -- --list` answered by `listed` (module-relative names)."""
        real = S.cargo_test_names
        S.cargo_test_names = lambda root, pkg: ["engine::" + n for n in listed]
        self.addCleanup(setattr, S, "cargo_test_names", real)
        args = argparse.Namespace(no_cargo=False, crate="demo")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            ok = S.verify_file(self.p("src/engine.rs"), args, self.root, base)
        return ok, out.getvalue()

    CARGO_LIST = [
        "tests::topic_a::a_one",
        "tests::topic_a::a_two",
        "tests::topic_b::b_one",
        "tests::topic_b::b_two",
        "tests::nested::n_one",
    ]

    def test_cargo_mode_passes_on_the_untouched_split(self):
        base = self.pipeline(rel="src/engine.rs")
        ok, out = self.cargo_verify(base, self.CARGO_LIST)
        self.assertTrue(ok, out)
        # b_one carries its own `#[cfg(unix)]` at the base: the only test the exemption covers
        self.assertIn("(1 cfg-conditional)", out)

    def test_cargo_mode_fails_when_a_platform_cfg_wraps_moved_tests(self):
        # cargo lists only what compiles here: the two tests under `#[cfg(windows)] mod topic_a;` are gone
        base = self.pipeline(rel="src/engine.rs")
        self.write(
            "src/engine/tests/mod.rs",
            self.read("src/engine/tests/mod.rs").replace("mod topic_a;", "#[cfg(windows)]\nmod topic_a;"),
        )
        ok, out = self.cargo_verify(base, [n for n in self.CARGO_LIST if "topic_a" not in n])
        self.assertFalse(ok, out)
        self.assertIn("topic_a", out)

    def test_cargo_mode_still_exempts_tests_the_base_already_conditioned(self):
        source = ENGINE.replace("#[cfg(test)]\nmod tests {", "#[cfg(test)]\n#[cfg(windows)]\nmod tests {")
        self.assertNotEqual(source, ENGINE)
        base = self.pipeline(rel="src/engine.rs", source=source)
        ok, out = self.cargo_verify(base, [])
        self.assertTrue(ok, out)
        self.assertIn("cfg-conditional", out)

    def test_fails_when_a_new_module_has_no_old_parent(self):
        base = self.pipeline()
        text = self.read("engine/tests/topic_a.rs")
        self.write("engine/tests/topic_a.rs", text + "\nmod deeper {\n    #[test]\n    fn d() {}\n}\n")
        code, out, err = self.verify(base)
        self.assertEqual(code, 1, out + err)

    def test_a_missing_child_file_is_reported(self):
        base = self.pipeline()
        os.remove(self.p("engine/tests/topic_b.rs"))
        code, out, err = self.verify(base)
        self.assertEqual(code, 1)
        self.assertIn("topic_b", out + err)

    def test_a_path_module_that_exists_at_the_base_is_opaque(self):
        text = ENGINE.replace("use std::fmt;\n", 'use std::fmt;\n\n#[path = "other/xx.rs"]\nmod xx;\n')
        self.write("engine.rs", text)
        self.write("other/xx.rs", "#[cfg(test)]\nmod tests {\n    #[test]\n    fn kept() {}\n}\n")
        base = self.commit_all()
        path = self.p("engine.rs")
        self.assertEqual(run("extract", path, "--module", "tests", "--mod-rs", "--doc", "T.")[0], 0)
        code, out, err = run("verify", "--base", base, "--no-cargo", path)
        self.assertEqual(code, 0, out + err)

    def test_a_path_module_new_since_the_base_is_refused(self):
        self.write("engine.rs", ENGINE)
        base = self.commit_all()
        path = self.write("engine.rs", ENGINE.replace("use std::fmt;\n", 'use std::fmt;\n\n#[path = "x.rs"]\nmod xx;\n'))
        self.write("x.rs", "fn x() {}\n")
        code, out, err = run("verify", "--base", base, "--no-cargo", path)
        self.assertEqual(code, 1)
        self.assertIn("path", out + err)

    def test_use_lines_compare_without_rustfmt_wrapping(self):
        self.assertEqual(S.norm_use("use a::{\n    B,\n    C,\n};\n"), "use a::{B, C};")
        self.assertEqual(S.norm_use("use a::{ B, C };"), "use a::{B, C};")

    def test_default_base_is_the_merge_base_with_main(self):
        self.write("engine.rs", ENGINE)
        self.commit_all()
        code, out, err = run("verify", "--no-cargo", self.p("engine.rs"))
        self.assertEqual(code, 0, out + err)
        self.assertIn("base", out)

    def test_selfcheck_finds_nothing_wrong_in_the_pipeline_result(self):
        self.pipeline()
        code, out, err = run("selfcheck", self.p("engine.rs"), self.p("engine/tests/mod.rs"), self.p("engine/tests/topic_a.rs"))
        self.assertEqual(code, 0, out + err)


CRATE_LIB = '''//! Demo.

mod helpers;

pub fn base() -> u32 {
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! twice {
        ($e:expr) => {
            $e + $e
        };
    }

    fn helper() -> u32 {
        base() + 1
    }

    #[test]
    fn one() {
        assert_eq!(helper(), 2);
    }

    #[test]
    fn two() {
        assert_eq!(twice!(helper()), 4);
    }

    // ---- three ----

    #[test]
    fn three() {
        assert_eq!(twice!(1), 2);
        let s = r#"keep
  this"#;
        assert_eq!(s.len(), 11);
    }

    mod nested {
        use super::*;

        #[test]
        fn four() {
            assert_eq!(super::helper(), 2);
        }
    }
}
'''


@unittest.skipUnless(HAVE_GIT and HAVE_RUSTFMT and HAVE_CARGO, "needs git, rustfmt and cargo")
class EndToEndTest(Tmp):
    def test_extract_split_fmt_verify_against_cargo(self):
        self.write(
            "Cargo.toml",
            '[package]\nname = "splitdemo"\nversion = "0.0.0"\nedition = "2024"\n\n[lib]\npath = "src/lib.rs"\n',
        )
        self.write(".gitignore", "target/\nCargo.lock\n")
        lib = self.write("src/lib.rs", CRATE_LIB)
        # a child module file that is no part of the split: its tests are cargo's, not the static list's
        self.write("src/helpers.rs", "#[cfg(test)]\nmod tests {\n    #[test]\n    fn untouched() {}\n}\n")
        base = self.commit_all()
        steps = [
            ("extract", lib, "--module", "tests", "--mod-rs", "--inner-cfg", "--doc", "Tests."),
            ("split", self.p("src/tests/mod.rs"), "--into", "pair", "--span", "one..two", "--doc", "One and two."),
            ("split", self.p("src/tests/mod.rs"), "--into", "last", "--item", "three", "--doc", "Three."),
            ("extract", self.p("src/tests/mod.rs"), "--module", "nested", "--doc", "Nested."),
        ]
        for step in steps:
            code, out, err = run(*step)
            self.assertEqual(code, 0, (step, err))
        fmt = subprocess.run(
            ["cargo", "fmt", "--manifest-path", self.p("Cargo.toml")], capture_output=True, text=True
        )
        self.assertEqual(fmt.returncode, 0, fmt.stderr)
        code, out, err = run("verify", "--base", base, "--crate", "splitdemo", lib)
        self.assertEqual(code, 0, out + err)
        self.assertIn("cargo 4/4", out)
        self.assertIn("verify ok", out)


class UsageTest(Tmp):
    def test_no_subcommand_is_a_usage_error(self):
        code, out, err = run()
        self.assertNotEqual(code, 0)

    def test_missing_file_names_it(self):
        code, out, err = run("outline", self.p("nope.rs"))
        self.assertEqual(code, 1)
        self.assertIn("nope.rs", err)

    def test_script_is_executable_python3_stdlib(self):
        self.assertTrue(os.access(SCRIPT, os.X_OK))
        with open(SCRIPT, encoding="utf-8") as f:
            self.assertEqual(f.readline().strip(), "#!/usr/bin/env python3")


class BareUsesTest(unittest.TestCase):
    def test_only_names_used_without_a_path_count(self):
        text = (
            "fn a() {\n"  # 1
            "    shared();\n"  # 2: a bare call
            "    x.shared();\n"  # 3: a method or field
            "    y::shared();\n"  # 4: behind a path
            "    let shared = 1;\n"  # 5: a binding
            "    let _ = S { shared: 2 };\n"  # 6: a field name
            "    fn shared() {}\n"  # 7: a definition
            "    shared::go();\n"  # 8: a bare path head
            "    let _ = &shared;\n"  # 9: a bare value
            '    let _ = "shared"; // shared\n'  # 10: a string and a comment
            "}\n"
        )
        got = S.bare_uses(S.Source(text), {"shared"})
        self.assertEqual(got, [("shared", 2), ("shared", 8), ("shared", 9)])

    def test_other_names_are_not_reported(self):
        self.assertEqual(S.bare_uses(S.Source("fn a() { other(); }\n"), {"shared"}), [])


class SelfcheckOneLinerTest(Tmp):
    def test_a_module_on_one_line_is_not_an_overlap(self):
        for text in (
            "mod x { fn a() {} }\n",
            "mod x { fn a() {} }\nmod y { fn b() {} }\n",
            "mod x { fn a() {}\n}\n",
            "mod x {\n    fn a() {} }\n",
            "mod x {}\n",
            "fn before() {}\n\nmod x { fn a() {} }\n\nfn after() {}\n",
            "mod outer {\n    mod x { fn a() {} }\n}\n",
        ):
            with self.subTest(text=text):
                path = self.write("x.rs", text)
                code, out, err = run("selfcheck", path)
                self.assertEqual(code, 0, text + out + err)

    def test_a_stray_line_in_a_multi_line_module_is_still_found(self):
        path = self.write("x.rs", "mod x {\n    fn a() {}\n    stray\n}\n")
        code, out, err = run("selfcheck", path)
        self.assertEqual(code, 1, out + err)


class WritesTest(Tmp):
    def apply(self, writes):
        with contextlib.redirect_stdout(io.StringIO()):
            writes.apply(False)

    def failing_replace(self, name, calls=None):
        real = os.replace

        def replace(src, dst, *rest, **kw):
            if os.path.basename(dst) == name and ".split-rs-" in os.path.basename(src):
                if calls is not None:
                    calls.append(dst)
                raise OSError(28, "No space left on device", dst)
            return real(src, dst, *rest, **kw)

        return mock.patch("os.replace", replace)

    def test_a_failed_rename_puts_back_what_was_renamed(self):
        a = self.write("a.txt", "A0\n")
        os.chmod(a, 0o755)
        b = self.write("b.txt", "B0\n")
        w = S.Writes()
        w.put(a, "A1\n")
        w.put(self.p("sub/c.txt"), "C1\n", new=True)
        w.put(b, "B1\n")
        with self.failing_replace("b.txt"), self.assertRaises(S.SplitError) as cm:
            self.apply(w)
        msg = str(cm.exception)
        self.assertIn("b.txt", msg)
        self.assertIn("restored", msg)
        self.assertEqual(self.read("a.txt"), "A0\n")
        self.assertEqual(os.stat(a).st_mode & 0o7777, 0o755)
        self.assertEqual(self.read("b.txt"), "B0\n")
        self.assertFalse(self.exists("sub/c.txt"))
        leftovers = [n for _d, _s, files in os.walk(self.root) for n in files if n.endswith(".tmp")]
        self.assertEqual(leftovers, [])

    def test_a_failed_first_rename_leaves_every_file_alone(self):
        a = self.write("a.txt", "A0\n")
        w = S.Writes()
        w.put(a, "A1\n")
        with self.failing_replace("a.txt"), self.assertRaises(S.SplitError) as cm:
            self.apply(w)
        self.assertNotIn("restored", str(cm.exception))
        self.assertEqual(self.read("a.txt"), "A0\n")
        self.assertEqual(sorted(os.listdir(self.root)), ["a.txt"])

    def test_a_clean_apply_still_writes_every_file(self):
        a = self.write("a.txt", "A0\n")
        w = S.Writes()
        w.put(a, "A1\n")
        w.put(self.p("n/b.txt"), "B1\n", new=True)
        self.apply(w)
        self.assertEqual((self.read("a.txt"), self.read("n/b.txt")), ("A1\n", "B1\n"))

    def test_a_failure_while_writing_the_temp_files_changes_nothing(self):
        a = self.write("a.txt", "A0\n")
        w = S.Writes()
        w.put(a, "A1\n")
        w.put(self.p("b.txt"), "B1\n", new=True)
        real = tempfile.mkstemp
        calls = []

        def mkstemp(*args, **kw):
            calls.append(1)
            if len(calls) == 2:
                raise OSError(28, "No space left on device")
            return real(*args, **kw)

        with mock.patch("tempfile.mkstemp", mkstemp), self.assertRaises(OSError):
            self.apply(w)
        self.assertEqual(self.read("a.txt"), "A0\n")
        self.assertEqual(sorted(os.listdir(self.root)), ["a.txt"])


class MainErrorsTest(Tmp):
    def assertMessage(self, code, err, *needles):
        self.assertEqual(code, 1, err)
        self.assertTrue(err.startswith("split-rs: "), err)
        self.assertNotIn("Traceback", err)
        for needle in needles:
            self.assertIn(needle, err)

    def test_an_os_error_is_a_message(self):
        with mock.patch.object(S, "cmd_outline", side_effect=PermissionError(13, "Permission denied", "/x")):
            code, out, err = run("outline", "whatever.rs")
        self.assertMessage(code, err, "Permission denied")

    def test_a_failed_subprocess_is_a_message(self):
        failure = subprocess.CalledProcessError(2, ["cargo", "test"])
        with mock.patch.object(S, "cmd_outline", side_effect=failure):
            code, out, err = run("outline", "whatever.rs")
        self.assertMessage(code, err, "cargo")

    def test_a_refusal_keeps_its_own_format(self):
        code, out, err = run("outline", self.p("nope.rs"))
        self.assertEqual(code, 1)
        self.assertNotIn("split-rs: ", err)

    def test_a_missing_git_is_a_message(self):
        empty = self.p("empty-bin")
        os.makedirs(empty)
        path = self.write("engine.rs", ENGINE)
        with mock.patch.dict(os.environ, {"PATH": empty}):
            code, out, err = run("verify", "--base", "HEAD", "--no-cargo", path)
        self.assertMessage(code, err, "git")

    @unittest.skipUnless(HAVE_GIT, "needs git")
    def test_a_missing_rustfmt_is_a_message(self):
        path = self.write("engine.rs", ENGINE)
        base = self.commit_all()
        real = subprocess.run

        def run_without_rustfmt(cmd, *args, **kw):
            if cmd and cmd[0] == "rustfmt":
                raise FileNotFoundError(2, "No such file or directory", "rustfmt")
            return real(cmd, *args, **kw)

        with mock.patch("subprocess.run", run_without_rustfmt):
            code, out, err = run("verify", "--base", base, "--no-cargo", path)
        self.assertMessage(code, err, "rustfmt")


# ---------------------------------------------------------------------------------------------------------
# CLEAN-13 M3 T6: impl members, visibility, delegation and their proof
# ---------------------------------------------------------------------------------------------------------

OUTLINE_IMPLS = '''//! Outline fixture.

use std::fmt;

struct State {
    n: u32,
}

impl State {
    /// Makes one.
    fn new() -> Self {
        State { n: 0 }
    }

    // ---- reading ----

    /// Reads.
    #[cfg(unix)]
    pub(super) fn read(&self) -> u32 {
        self.n
    }

    const LIMIT: u32 = 3;
}

impl State {
    fn again(&self) {}
}

impl fmt::Debug for State {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        Ok(())
    }

    type Alias = u32;
}
'''


class OutlineImplTest(Tmp):
    def outline(self, impl):
        path = self.write("state.rs", OUTLINE_IMPLS)
        return run("outline", path, "--impl", impl)

    def test_lists_members_with_docs_cfg_vis_and_the_section_comment_of_the_next_member(self):
        code, out, err = self.outline("impl State")
        self.assertEqual(code, 0, err)
        lines = out.splitlines()
        self.assertIn("3 members", lines[0])
        self.assertIn("header: impl State", out)
        self.assertEqual(
            [ln for ln in lines if ln.startswith("L")],
            ["L10-13 fn new", "L15-21 fn read [cfg(unix)] [pub(super)]", "L23-23 const LIMIT"],
        )

    def test_selects_by_first_line_and_by_repeat_number(self):
        code, out, err = self.outline("L9")
        self.assertEqual(code, 0, err)
        self.assertIn("L23-23 const LIMIT", out)
        code, out, err = self.outline("impl State#2")
        self.assertEqual(code, 0, err)
        self.assertIn("1 members", out.splitlines()[0])
        self.assertIn("L27-27 fn again", out)
        self.assertNotIn("fn new", out)

    def test_a_trait_impls_members(self):
        code, out, err = self.outline("impl fmt::Debug for State")
        self.assertEqual(code, 0, err)
        self.assertIn("L31-33 fn fmt", out)
        self.assertIn("L35-35 type Alias", out)
        self.assertIn("2 members", out.splitlines()[0])

    def test_the_block_header_carries_attributes_and_where_clause(self):
        text = "#[cfg(unix)]\nimpl<T> Foo<T>\nwhere\n    T: Clone,\n{\n    fn a(&self) {}\n}\n"
        path = self.write("foo.rs", text)
        code, out, err = run("outline", path, "--impl", "impl<T> Foo<T>")
        self.assertEqual(code, 0, err)
        self.assertIn("header: #[cfg(unix)] impl<T> Foo<T> where T: Clone", out)

    def test_refuses_what_is_no_impl(self):
        path = self.write("state.rs", OUTLINE_IMPLS)
        for ref in ("State", "impl Nope", "L5"):
            code, out, err = run("outline", path, "--impl", ref)
            self.assertEqual(code, 1, ref)
            self.assertIn("impl", err)

    def test_refuses_a_block_whose_braces_share_lines_with_members(self):
        path = self.write("one.rs", "impl X { fn a(&self) {} }\n")
        code, out, err = run("outline", path, "--impl", "impl X")
        self.assertEqual(code, 1)
        self.assertIn("one.rs:1", err)


IMPLS = '''//! Engine.

use std::fmt;

pub struct Engine<'a, S> {
    store: &'a S,
}

/// Docs of the block.
#[cfg(unix)]
impl<'a, S> Engine<'a, S>
where
    S: Clone + fmt::Debug,
    'a: 'static,
{
    /// Makes one.
    pub fn new(store: &'a S) -> Self {
        Engine { store }
    }

    // ---- reading ----

    /// Reads.
    #[cfg(unix)]
    pub(super) fn read(&self) -> u32 {
        super::base() + self::local() + 1
    }

    fn local() -> u32 {
        let s = "super::x self::y"; // super::x self::y
        1
    }

    const LIMIT: u32 = 3;
}

impl fmt::Debug for Engine<'_, ()> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "engine")
    }
}

pub fn production() -> u32 {
    1
}

fn helper() -> u32 {
    production() + 1
}
'''

IMPL = "impl<'a, S> Engine<'a, S>"
BLOCK_HEAD = "#[cfg(unix)]\nimpl<'a, S> Engine<'a, S>\nwhere\n    S: Clone + fmt::Debug,\n    'a: 'static,\n{\n"


class SplitImplTest(Tmp):
    def test_members_move_into_a_new_block_with_the_header_and_the_cfg_but_no_docs(self):
        path = self.write("engine.rs", IMPLS)
        code, out, err = run("split", path, "--into", "reading", "--impl", IMPL, "--span", "read..local", "--doc", "Reading.")
        self.assertEqual(code, 0, err)
        self.assertEqual(
            self.read("engine/reading.rs"),
            "//! Reading.\n\nuse super::*;\n\n"
            + BLOCK_HEAD
            + "    // ---- reading ----\n\n"
            "    /// Reads.\n"
            "    #[cfg(unix)]\n"
            "    pub(in super::super) fn read(&self) -> u32 {\n"
            "        super::super::base() + super::local() + 1\n"
            "    }\n\n"
            "    pub(super) fn local() -> u32 {\n"
            '        let s = "super::x self::y"; // super::x self::y\n'
            "        1\n"
            "    }\n"
            "}\n",
        )
        parent = self.read("engine.rs")
        self.assertIn("/// Docs of the block.\n#[cfg(unix)]\nimpl<'a, S> Engine<'a, S>\nwhere\n", parent)
        self.assertIn(
            "    /// Makes one.\n    pub fn new(store: &'a S) -> Self {\n        Engine { store }\n    }\n\n    const LIMIT: u32 = 3;\n}\n",
            parent,
        )
        self.assertNotIn("fn read", parent)
        self.assertNotIn("\n\n\n", parent)
        self.assertTrue(parent.endswith("}\n\nmod reading;\n"), parent[-60:])
        self.assertIn("2 members", out)

    def test_the_outline_of_the_split_block_lists_what_is_left(self):
        path = self.write("engine.rs", IMPLS)
        self.assertEqual(run("split", path, "--into", "reading", "--impl", IMPL, "--item", "read", "--item", "local")[0], 0)
        code, out, err = run("outline", path, "--impl", IMPL)
        self.assertEqual(code, 0, err)
        self.assertIn("2 members", out)
        self.assertNotIn("fn read", out)

    def test_append_merges_into_the_block_with_the_same_header(self):
        path = self.write("engine.rs", IMPLS)
        self.assertEqual(run("split", path, "--into", "reading", "--impl", IMPL, "--item", "read", "--doc", "R.")[0], 0)
        before = self.tree()
        code, out, err = run("split", path, "--into", "reading", "--impl", IMPL, "--item", "LIMIT")
        self.assertEqual(code, 1)
        self.assertEqual(self.tree(), before)
        code, out, err = run("split", path, "--into", "reading", "--impl", IMPL, "--item", "LIMIT", "--append")
        self.assertEqual(code, 0, err)
        child = self.read("engine/reading.rs")
        self.assertEqual(child.count("impl<'a, S> Engine<'a, S>"), 1)
        self.assertTrue(child.endswith("    }\n\n    pub(super) const LIMIT: u32 = 3;\n}\n"), child[-80:])
        self.assertEqual(self.read("engine.rs").count("mod reading;"), 1)

    def test_append_adds_a_second_block_when_no_header_matches(self):
        path = self.write("engine.rs", IMPLS + "\nimpl Engine<'static, ()> {\n    fn more(&self) {}\n}\n")
        self.assertEqual(run("split", path, "--into", "reading", "--impl", IMPL, "--item", "read", "--doc", "R.")[0], 0)
        code, out, err = run("split", path, "--into", "reading", "--impl", "impl Engine<'static, ()>", "--item", "more", "--append")
        self.assertEqual(code, 0, err)
        child = self.read("engine/reading.rs")
        self.assertEqual(child.count("\nimpl"), 2)
        self.assertIn("\n}\n\nimpl Engine<'static, ()> {\n    pub(super) fn more(&self) {}\n}\n", child)

    def test_every_member_selected_moves_the_block_whole_with_its_docs(self):
        path = self.write("engine.rs", IMPLS)
        code, out, err = run("split", path, "--into", "all", "--impl", IMPL, "--span", "new..LIMIT", "--doc", "All.")
        self.assertEqual(code, 0, err)
        child = self.read("engine/all.rs")
        self.assertIn("/// Docs of the block.\n" + BLOCK_HEAD + "    /// Makes one.\n    pub fn new(", child)
        self.assertIn("    pub(in super::super) fn read(&self) -> u32 {", child)
        self.assertIn("    pub(super) fn local() -> u32 {", child)
        self.assertIn("    pub(super) const LIMIT: u32 = 3;\n}\n", child)
        parent = self.read("engine.rs")
        self.assertNotIn("impl<'a, S>", parent)
        self.assertNotIn("Docs of the block", parent)
        self.assertIn("impl fmt::Debug for Engine", parent)
        self.assertTrue(parent.endswith("fn helper() -> u32 {\n    production() + 1\n}\n\nmod all;\n"), parent[-80:])

    def test_a_trait_impl_is_refused_toward_delegate(self):
        path = self.write("engine.rs", IMPLS)
        before = self.tree()
        code, out, err = run("split", path, "--into", "dbg", "--impl", "impl fmt::Debug for Engine<'_, ()>", "--item", "fmt")
        self.assertEqual(code, 1)
        self.assertIn("delegate", err)
        self.assertEqual(self.tree(), before)

    def test_refusals_write_nothing(self):
        path = self.write("engine.rs", IMPLS)
        before = self.tree()
        for args in (
            ("--impl", "impl Nope", "--item", "read"),
            ("--impl", IMPL, "--item", "nope"),
            ("--impl", IMPL, "--span", "local..read"),
            ("--impl", IMPL),
            ("--impl", "Engine", "--item", "read"),
        ):
            code, out, err = run("split", path, "--into", "t", *args)
            self.assertEqual(code, 1, args)
        self.assertEqual(self.tree(), before)

    def test_dry_run_writes_nothing(self):
        path = self.write("engine.rs", IMPLS)
        before = self.tree()
        code, out, err = run("split", path, "--into", "reading", "--impl", IMPL, "--item", "read", "--dry-run")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.tree(), before)
        self.assertIn("reading.rs", out)

    def test_a_minimal_split_has_exact_text(self):
        path = self.write("engine.rs", "impl Foo {\n    fn a(&self) {}\n\n    fn b(&self) {}\n}\n")
        code, out, err = run("split", path, "--into", "t", "--impl", "impl Foo", "--item", "a")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.read("engine.rs"), "impl Foo {\n    fn b(&self) {}\n}\n\nmod t;\n")
        self.assertEqual(
            self.read("engine/t.rs"),
            "//! The `t` topic of `engine`.\n\nuse super::*;\n\nimpl Foo {\n    pub(super) fn a(&self) {}\n}\n",
        )


VIS_SRC = '''//! B.

use std::fmt;

fn private_fn() -> u32 {
    super::up() + self::here()
}

pub(super) fn sup_fn() {}

pub(self) fn self_fn() {}

pub fn pub_fn() {}

pub(crate) fn crate_fn() {}

pub(in crate::x) fn in_fn() {}

pub(in super::peer) fn peer_fn() {}

pub struct Thing {
    n: u32,
}

impl fmt::Debug for Thing {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        Ok(())
    }
}

impl Thing {
    fn secret(&self) -> u32 {
        self.n
    }

    pub(super) fn open(&self) {}
}

mod walk;

#[cfg(test)]
mod tests;
'''


class CfgHasTestTest(unittest.TestCase):
    def test_test_as_a_predicate_atom_counts(self):
        for cfg in (
            "cfg(test)",
            "cfg( test )",
            'cfg(all(test, feature = "x"))',
            'cfg(all(test, feature = "test-support"))',
            "cfg(any(test, unix))",
            'cfg(all(unix, any(feature = "x", test)))',
        ):
            with self.subTest(cfg=cfg):
                self.assertTrue(S.cfg_has_test(cfg))

    def test_other_predicates_and_a_negated_test_do_not(self):
        for cfg in (
            'cfg(feature = "test-support")',
            'cfg(feature = "test")',
            "cfg(not(test))",
            "cfg(all(unix, not(test)))",
            "cfg(unix)",
            "cfg(test_support)",
            "cfg(test = \"x\")",
            "cfg_attr(test, allow(unused))",
            "allow(test)",
        ):
            with self.subTest(cfg=cfg):
                self.assertFalse(S.cfg_has_test(cfg))

    def test_a_cfg_attr_whose_expansion_holds_a_path_is_found(self):
        for attr in (
            'cfg_attr(test, path = "evil.rs")',
            'cfg_attr(all(unix, test), allow(x), path="evil.rs")',
            'cfg_attr(unix, cfg_attr(test, path = "evil.rs"))',
        ):
            with self.subTest(attr=attr):
                self.assertTrue(S.cfg_attr_has_path(attr))
        for attr in ('cfg_attr(test, allow(unused))', 'cfg_attr(test, doc = "path = x")', 'path = "x.rs"', "cfg(test)"):
            with self.subTest(attr=attr):
                self.assertFalse(S.cfg_attr_has_path(attr))


class VisTest(unittest.TestCase):
    def test_vis_down_table(self):
        for vis, base, want in (
            ("", None, "pub(super)"),
            ("pub(self)", None, "pub(super)"),
            ("pub(super)", None, "pub(in super::super)"),
            ("pub(super)", ["a", "b"], "pub(in crate::a)"),
            ("pub(super)", ["a"], "pub(crate)"),
            ("pub(in super::x)", None, "pub(in super::super::x)"),
            ("pub(in super::x)", ["a", "b"], "pub(in super::super::x)"),
            ("pub(in super)", None, "pub(in super::super)"),
            ("pub(in self::x)", None, "pub(in super::x)"),
            ("pub(in self)", None, "pub(in super)"),
            ("pub", ["a"], "pub"),
            ("pub(crate)", ["a"], "pub(crate)"),
            ("pub(in crate::x)", None, "pub(in crate::x)"),
        ):
            self.assertEqual(S.vis_down(vis, base), want, (vis, base))

    def test_rewrite_down_moves_self_to_super_and_hoist_undoes_it(self):
        src = 'fn f() {\n    let _ = self::a::b();\n    let s = "self::a"; // self::a\n    let _ = x.self_like();\n}\n'
        down = S.rewrite_down(src)
        self.assertEqual(down, 'fn f() {\n    let _ = super::a::b();\n    let s = "self::a"; // self::a\n    let _ = x.self_like();\n}\n')
        self.assertEqual(S.rewrite_up(down), src)


class SplitVisTest(Tmp):
    def test_vis_rewrite_of_every_form_under_src(self):
        path = self.write("src/a/b.rs", VIS_SRC)
        code, out, err = run("split", path, "--into", "area", "--vis", "--span", "private_fn..peer_fn", "--doc", "Area.")
        self.assertEqual(code, 0, err)
        self.assertEqual(
            self.read("src/a/b/area.rs"),
            "//! Area.\n\nuse super::*;\n\n"
            "pub(super) fn private_fn() -> u32 {\n    super::super::up() + super::here()\n}\n\n"
            "pub(in crate::a) fn sup_fn() {}\n\n"
            "pub(super) fn self_fn() {}\n\n"
            "pub fn pub_fn() {}\n\n"
            "pub(crate) fn crate_fn() {}\n\n"
            "pub(in crate::x) fn in_fn() {}\n\n"
            "pub(in super::super::peer) fn peer_fn() {}\n",
        )
        parent = self.read("src/a/b.rs")
        self.assertIn("mod walk;\nmod area;\npub use area::*;\n\n#[cfg(test)]\nmod tests;\n", parent)
        self.assertNotIn("fn private_fn", parent)

    def test_pub_super_without_src_becomes_in_super_super(self):
        path = self.write("engine.rs", "pub(super) fn sup_fn() {}\n\nfn p() {}\n")
        code, out, err = run("split", path, "--into", "area", "--vis", "--span", "sup_fn..p")
        self.assertEqual(code, 0, err)
        child = self.read("engine/area.rs")
        self.assertIn("pub(in super::super) fn sup_fn() {}", child)
        self.assertIn("pub(super) fn p() {}", child)

    def test_the_parent_gets_a_glob_as_wide_as_the_widest_moved_item(self):
        for source, glob in (
            ("fn a() {}", "use area::*;"),
            ("pub(self) fn a() {}", "use area::*;"),
            ("pub(super) fn a() {}", "pub(super) use area::*;"),
            ("pub(crate) fn a() {}", "pub(crate) use area::*;"),
            ("pub fn a() {}", "pub use area::*;"),
            ("pub(in super::x) fn a() {}", "pub(in super::x) use area::*;"),
            ("fn a() {}\n\npub(crate) fn b() {}", "pub(crate) use area::*;"),
            ("pub(crate) fn a() {}\n\npub fn b() {}\n\nfn c() {}", "pub use area::*;"),
        ):
            with self.subTest(source=source):
                path = self.write("engine.rs", "fn marker() {}\n\n" + source + "\n")
                code, out, err = run("split", path, "--into", "area", "--vis", "--span", "a..%s" % ("c" if "fn c" in source else "b" if "fn b" in source else "a"))
                self.assertEqual(code, 0, err)
                self.assertTrue(self.read("engine.rs").endswith("\nmod area;\n%s\n" % glob), self.read("engine.rs"))
                shutil.rmtree(self.p("engine"))

    def test_append_widens_a_narrower_glob(self):
        path = self.write("engine.rs", "fn marker() {}\n\nfn a() {}\n\npub fn b() {}\n")
        self.assertEqual(run("split", path, "--into", "area", "--vis", "--item", "a")[0], 0)
        self.assertTrue(self.read("engine.rs").endswith("\nmod area;\nuse area::*;\n"))
        code, out, err = run("split", path, "--into", "area", "--vis", "--item", "b", "--append")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.read("engine.rs"), "fn marker() {}\n\nmod area;\npub use area::*;\n")

    def test_append_keeps_a_wider_glob(self):
        path = self.write("engine.rs", "fn marker() {}\n\npub fn a() {}\n\nfn b() {}\n")
        self.assertEqual(run("split", path, "--into", "area", "--vis", "--item", "a")[0], 0)
        self.assertEqual(run("split", path, "--into", "area", "--vis", "--item", "b", "--append")[0], 0)
        self.assertEqual(self.read("engine.rs"), "fn marker() {}\n\nmod area;\npub use area::*;\n")

    def test_only_impls_moving_adds_no_glob(self):
        path = self.write("engine.rs", "struct S;\n\nimpl S {\n    fn m(&self) {}\n}\n")
        code, out, err = run("split", path, "--into", "area", "--vis", "--item", "impl S")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.read("engine.rs"), "struct S;\n\nmod area;\n")
        self.assertEqual(
            self.read("engine/area.rs"),
            "//! The `area` topic of `engine`.\n\nuse super::*;\n\nimpl S {\n    pub(super) fn m(&self) {}\n}\n",
        )

    def test_the_mod_line_goes_after_the_last_non_test_mod(self):
        path = self.write("engine.rs", "mod a;\nmod b;\n\nfn f() {}\n\n#[cfg(test)]\nmod tests;\n")
        self.assertEqual(run("split", path, "--into", "area", "--vis", "--item", "f")[0], 0)
        self.assertEqual(self.read("engine.rs"), "mod a;\nmod b;\nmod area;\nuse area::*;\n\n#[cfg(test)]\nmod tests;\n")

    def test_the_mod_line_goes_before_a_trailing_test_mod_when_there_is_no_other(self):
        path = self.write("engine.rs", "fn f() {}\n\nfn g() {}\n\n#[cfg(test)]\nmod tests;\n")
        self.assertEqual(run("split", path, "--into", "area", "--vis", "--item", "f")[0], 0)
        self.assertEqual(self.read("engine.rs"), "fn g() {}\n\nmod area;\nuse area::*;\n\n#[cfg(test)]\nmod tests;\n")

    def test_a_test_mod_is_found_by_the_test_predicate_not_by_the_exact_cfg(self):
        for cfg in ('all(test, feature = "test-support")', 'any(test, feature = "x")', "all(test, unix)"):
            with self.subTest(cfg=cfg):
                shutil.rmtree(self.p("engine"), ignore_errors=True)
                path = self.write("engine.rs", "mod a;\nmod b;\n\nfn f() {}\n\n#[cfg(%s)]\nmod tests;\n" % cfg)
                self.assertEqual(run("split", path, "--into", "area", "--vis", "--item", "f")[0], 0)
                self.assertEqual(
                    self.read("engine.rs"),
                    "mod a;\nmod b;\nmod area;\nuse area::*;\n\n#[cfg(%s)]\nmod tests;\n" % cfg,
                )

    def test_the_mod_line_goes_before_a_trailing_mod_that_holds_test_among_other_predicates(self):
        path = self.write(
            "engine.rs", 'fn f() {}\n\nfn g() {}\n\n#[cfg(all(test, feature = "test-support"))]\nmod tests;\n'
        )
        self.assertEqual(run("split", path, "--into", "area", "--vis", "--item", "f")[0], 0)
        self.assertEqual(
            self.read("engine.rs"),
            'fn g() {}\n\nmod area;\nuse area::*;\n\n#[cfg(all(test, feature = "test-support"))]\nmod tests;\n',
        )

    def test_the_mod_line_goes_to_the_end_without_any_mod(self):
        path = self.write("engine.rs", "fn f() {}\n\nfn g() {}\n")
        self.assertEqual(run("split", path, "--into", "area", "--vis", "--item", "f")[0], 0)
        self.assertEqual(self.read("engine.rs"), "fn g() {}\n\nmod area;\nuse area::*;\n")

    def test_struct_and_its_impls_in_a_span_stay_and_are_listed(self):
        path = self.write("src/a/b.rs", VIS_SRC)
        code, out, err = run("split", path, "--into", "area", "--vis", "--span", "crate_fn..impl Thing", "--doc", "A.")
        self.assertEqual(code, 0, err)
        kept = out.split("kept", 1)[1]
        for name in ("Thing", "impl fmt::Debug for Thing", "impl Thing"):
            self.assertIn(name, kept)
        parent = self.read("src/a/b.rs")
        self.assertIn("pub struct Thing {", parent)
        self.assertIn("impl fmt::Debug for Thing {", parent)
        self.assertIn("    fn secret(&self) -> u32 {", parent)
        self.assertNotIn("fn crate_fn", parent)
        self.assertNotIn("struct", self.read("src/a/b/area.rs"))

    def test_item_of_a_struct_is_refused(self):
        path = self.write("src/a/b.rs", VIS_SRC)
        before = self.tree()
        code, out, err = run("split", path, "--into", "area", "--vis", "--item", "Thing")
        self.assertEqual(code, 1)
        self.assertIn("struct", err)
        self.assertIn("Thing", err)
        self.assertEqual(self.tree(), before)

    def test_item_of_an_inherent_impl_of_a_struct_moves_it_with_member_vis_rewritten(self):
        path = self.write("src/a/b.rs", VIS_SRC)
        code, out, err = run("split", path, "--into", "area", "--vis", "--item", "impl Thing", "--doc", "A.")
        self.assertEqual(code, 0, err)
        self.assertEqual(
            self.read("src/a/b/area.rs"),
            "//! A.\n\nuse super::*;\n\n"
            "impl Thing {\n"
            "    pub(super) fn secret(&self) -> u32 {\n        self.n\n    }\n\n"
            "    pub(in crate::a) fn open(&self) {}\n"
            "}\n",
        )
        parent = self.read("src/a/b.rs")
        self.assertIn("mod walk;\nmod area;\n\n#[cfg(test)]\nmod tests;\n", parent)
        self.assertNotIn("use area", parent)

    def test_item_of_a_trait_impl_moves_it_as_is(self):
        path = self.write("src/a/b.rs", VIS_SRC)
        code, out, err = run("split", path, "--into", "area", "--vis", "--item", "impl fmt::Debug for Thing", "--doc", "A.")
        self.assertEqual(code, 0, err)
        self.assertIn(
            "impl fmt::Debug for Thing {\n    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {\n        Ok(())\n    }\n}\n",
            self.read("src/a/b/area.rs"),
        )

    def test_use_mod_macro_and_extern_stay(self):
        path = self.write("engine.rs", "use std::fmt;\n\nmacro_rules! m {\n    () => {};\n}\n\nfn f() {}\n\nmod w;\n")
        code, out, err = run("split", path, "--into", "area", "--vis", "--span", "use std::fmt..f")
        self.assertEqual(code, 0, err)
        kept = out.split("kept", 1)[1]
        self.assertIn("use std::fmt", kept)
        self.assertIn("macro_rules m", kept)
        self.assertEqual(run("split", path, "--into", "other", "--vis", "--item", "w")[0], 1)

    def test_without_vis_nothing_is_rewritten(self):
        path = self.write("engine.rs", "fn f() {}\n\nfn g() {}\n")
        code, out, err = run("split", path, "--into", "area", "--span", "f..g")
        self.assertEqual(code, 0, err)
        self.assertNotIn("pub(", self.read("engine/area.rs"))
        self.assertNotIn("use area", self.read("engine.rs"))

    def test_a_topic_named_like_an_item_is_refused_under_vis_too(self):
        path = self.write("engine.rs", "fn f() {}\n\nfn g() {}\n")
        before = self.tree()
        code, out, err = run("split", path, "--into", "g", "--vis", "--item", "f")
        self.assertEqual(code, 1)
        self.assertEqual(self.tree(), before)


DELEGATE = '''//! Store.

use std::collections::HashMap;

pub struct PgStore;

pub trait WriteStore {
    async fn count(&self, ev: &[u8], x: Option<HashMap<u32, u32>>) -> usize;
}

#[allow(unused)]
impl WriteStore for PgStore {
    /// Counts the events.
    ///
    /// Longer.
    async fn count(&self, ev: &[u8], x: Option<HashMap<u32, u32>>) -> usize {
        let n = ev.len();
        let _ = x;
        let k = super::bump(n);
        k + self::local()
    }

    async fn clear(&self) {
        self.run("delete").await;
        self.run("vacuum").await;
        self.run("analyze").await;
        self.run("done").await;
    }

    fn name(&self) -> &str {
        let a = 1;
        let b = a + 1;
        let _ = b;
        "pg"
    }

    async fn bump(&self, mut n: u32) -> u32 {
        n += 1;
        n *= 2;
        n -= 1;
        n
    }

    async fn make(label: &str) -> u32 {
        let n = label.len() as u32;
        let m = n + 1;
        let o = m * 2;
        o + 1
    }

    fn id(&self) -> u32 {
        1
    }
}
'''

TRAIT_IMPL = "impl WriteStore for PgStore"
LONG_BODY = "        let a = 1;\n        let b = 2;\n        let c = 3;\n        a + b + c\n"


def store_with(member, header=TRAIT_IMPL):
    return "//! S.\n\nstruct PgStore;\n\n%s {\n%s}\n" % (header, member)


class DelegateTest(Tmp):
    def delegate(self, *args, text=DELEGATE, rel="write.rs"):
        path = self.write(rel, text)
        return path, run("delegate", path, "--impl", TRAIT_IMPL, "--into", "area", *args)

    def test_delegates_and_bodies_with_their_exact_text(self):
        path, (code, out, err) = self.delegate("--span", "count..id", "--doc", "Area.")
        self.assertEqual(code, 0, err)
        self.assertEqual(
            self.read("write/area.rs"),
            "//! Area.\n\nuse super::*;\n\n"
            "#[allow(unused)]\n"
            "impl PgStore {\n"
            "    /// Counts the events.\n"
            "    ///\n"
            "    /// Longer.\n"
            "    pub(super) async fn count_impl(&self, ev: &[u8], x: Option<HashMap<u32, u32>>) -> usize {\n"
            "        let n = ev.len();\n"
            "        let _ = x;\n"
            "        let k = super::super::bump(n);\n"
            "        k + super::local()\n"
            "    }\n\n"
            "    pub(super) async fn clear_impl(&self) {\n"
            '        self.run("delete").await;\n'
            '        self.run("vacuum").await;\n'
            '        self.run("analyze").await;\n'
            '        self.run("done").await;\n'
            "    }\n\n"
            "    pub(super) fn name_impl(&self) -> &str {\n"
            "        let a = 1;\n"
            "        let b = a + 1;\n"
            "        let _ = b;\n"
            '        "pg"\n'
            "    }\n\n"
            "    pub(super) async fn bump_impl(&self, mut n: u32) -> u32 {\n"
            "        n += 1;\n"
            "        n *= 2;\n"
            "        n -= 1;\n"
            "        n\n"
            "    }\n\n"
            "    pub(super) async fn make_impl(label: &str) -> u32 {\n"
            "        let n = label.len() as u32;\n"
            "        let m = n + 1;\n"
            "        let o = m * 2;\n"
            "        o + 1\n"
            "    }\n"
            "}\n",
        )
        parent = self.read("write.rs")
        self.assertIn(
            "#[allow(unused)]\nimpl WriteStore for PgStore {\n"
            "    fn count(&self, ev: &[u8], x: Option<HashMap<u32, u32>>) -> impl Future<Output = usize> {\n"
            "        self.count_impl(ev, x)\n"
            "    }\n\n"
            "    fn clear(&self) -> impl Future<Output = ()> {\n"
            "        self.clear_impl()\n"
            "    }\n\n"
            "    fn name(&self) -> &str {\n"
            "        self.name_impl()\n"
            "    }\n\n"
            "    fn bump(&self, n: u32) -> impl Future<Output = u32> {\n"
            "        self.bump_impl(n)\n"
            "    }\n\n"
            "    fn make(label: &str) -> impl Future<Output = u32> {\n"
            "        Self::make_impl(label)\n"
            "    }\n\n"
            "    fn id(&self) -> u32 {\n"
            "        1\n"
            "    }\n"
            "}\n\nmod area;\n",
            parent,
        )
        self.assertNotIn("\n\n\n", parent)
        self.assertIn("kept", out)
        self.assertIn("id", out.split("kept", 1)[1])
        self.assertIn("delegated 5", out)

    def test_a_short_member_stays_whole_even_when_asked_for(self):
        path, (code, out, err) = self.delegate("--item", "id", "--item", "count")
        self.assertEqual(code, 0, err)
        self.assertIn("fn id(&self) -> u32 {\n        1\n    }", self.read("write.rs"))
        self.assertNotIn("id_impl", self.read("write/area.rs"))
        self.assertIn("count_impl", self.read("write/area.rs"))

    def test_only_short_members_selected_is_refused(self):
        path, (code, out, err) = self.delegate("--item", "id")
        self.assertEqual(code, 1)
        self.assertIn("short", err)
        self.assertFalse(self.exists("write/area.rs"))

    def test_suffix_append_and_dry_run(self):
        path, (code, out, err) = self.delegate("--item", "count", "--suffix", "_inner", "--doc", "A.")
        self.assertEqual(code, 0, err)
        self.assertIn("self.count_inner(ev, x)", self.read("write.rs"))
        self.assertIn("async fn count_inner(", self.read("write/area.rs"))
        before = self.tree()
        code, out, err = run("delegate", path, "--impl", TRAIT_IMPL, "--into", "area", "--item", "clear")
        self.assertEqual(code, 1, "the child exists")
        self.assertEqual(self.tree(), before)
        code, out, err = run("delegate", path, "--impl", TRAIT_IMPL, "--into", "area", "--item", "clear", "--item", "name", "--append", "--dry-run")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.tree(), before)
        self.assertIn("self.clear_impl()", out)
        self.assertIn("pub(super) async fn clear_impl(&self) {", out)
        code, out, err = run("delegate", path, "--impl", TRAIT_IMPL, "--into", "area", "--item", "clear", "--item", "name", "--append")
        self.assertEqual(code, 0, err)
        child = self.read("write/area.rs")
        self.assertEqual(child.count("impl PgStore"), 1)
        self.assertLess(child.index("count_inner"), child.index("clear_impl"))
        self.assertEqual(self.read("write.rs").count("mod area;"), 1)

    def test_dry_run_prints_delegates_and_bodies_and_writes_nothing(self):
        path = self.write("write.rs", DELEGATE)
        before = self.tree()
        code, out, err = run("delegate", path, "--impl", TRAIT_IMPL, "--into", "area", "--span", "count..bump", "--dry-run")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.tree(), before)
        self.assertIn("    fn count(&self, ev: &[u8], x: Option<HashMap<u32, u32>>) -> impl Future<Output = usize> {\n        self.count_impl(ev, x)\n    }", out)
        self.assertIn("    pub(super) async fn count_impl(&self, ev: &[u8], x: Option<HashMap<u32, u32>>) -> usize {", out)
        self.assertIn("self.bump_impl(n)", out)

    def test_a_long_signature_wraps_at_100_columns(self):
        member = (
            "    async fn long_name_here(&self, first_argument: &[u8], second_argument: Option<HashMap<String, Vec<u8>>>) -> Result<usize, String> {\n"
            + LONG_BODY * 3
            + "    }\n"
        )
        path, (code, out, err) = self.delegate("--item", "long_name_here", text=store_with(member))
        self.assertEqual(code, 0, err)
        parent = self.read("write.rs")
        self.assertIn(
            "    fn long_name_here(\n"
            "        &self,\n"
            "        first_argument: &[u8],\n"
            "        second_argument: Option<HashMap<String, Vec<u8>>>,\n"
            "    ) -> impl Future<Output = Result<usize, String>> {\n"
            "        self.long_name_here_impl(first_argument, second_argument)\n"
            "    }\n",
            parent,
        )
        for line in parent.splitlines():
            self.assertLessEqual(len(line), 100, line)

    def test_a_typed_receiver_and_method_generics_and_where_are_copied(self):
        member = "    async fn g<T: Into<u32>>(&self, t: T) -> u32\n    where\n        T: Copy,\n    {\n" + LONG_BODY + "    }\n"
        path, (code, out, err) = self.delegate("--item", "g", text=store_with(member))
        self.assertEqual(code, 0, err)
        self.assertIn("fn g<T: Into<u32>>(&self, t: T) -> impl Future<Output = u32>", self.read("write.rs"))
        self.assertIn("self.g_impl(t)", self.read("write.rs"))
        self.assertIn("where", self.read("write.rs").split("fn g<")[1].split("self.g_impl")[0])

    def refuses(self, member, needle, header=TRAIT_IMPL, impl=TRAIT_IMPL, item=None, files=None):
        path = self.write("src/write.rs", store_with(member, header))
        self.write("Cargo.toml", '[package]\nname = "t"\nversion = "0.0.0"\nedition = "2024"\n')
        for rel, text in (files or {}).items():
            self.write(rel, text)
        before = self.tree()
        code, out, err = run("delegate", path, "--impl", impl, "--into", "area", "--item", item or "m")
        self.assertEqual(code, 1, out + err)
        self.assertIn(needle, err)
        self.assertEqual(self.tree(), before)

    def test_refuses_a_pattern_parameter(self):
        self.refuses("    async fn m(&self, (a, b): (u32, u32)) -> u32 {\n" + LONG_BODY + "    }\n", "pattern")
        self.refuses("    async fn m(&self, _: u32) -> u32 {\n" + LONG_BODY + "    }\n", "pattern")
        self.refuses("    async fn m(&self, ref a: u32) -> u32 {\n" + LONG_BODY + "    }\n", "pattern")

    def test_refuses_a_cfg_member(self):
        self.refuses("    #[cfg(unix)]\n    async fn m(&self) -> u32 {\n" + LONG_BODY + "    }\n", "cfg")

    def test_refuses_a_generic_impl(self):
        self.refuses(
            "    async fn m(&self) -> u32 {\n" + LONG_BODY + "    }\n",
            "generic",
            header="impl<T> WriteStore for PgStore<T>",
            impl="impl<T> WriteStore for PgStore<T>",
        )

    def test_refuses_a_derived_name_defined_anywhere_in_the_crate(self):
        self.refuses(
            "    async fn m(&self) -> u32 {\n" + LONG_BODY + "    }\n",
            "m_impl",
            files={"src/other.rs": "pub fn m_impl() {}\n"},
        )

    def test_refuses_a_member_that_is_not_a_fn(self):
        self.refuses("    type Out = u32;\n    async fn m(&self) -> u32 {\n" + LONG_BODY + "    }\n", "not a fn", item="Out")

    def test_refuses_unsafe_const_and_extern_fns(self):
        self.refuses("    unsafe fn m(&self) -> u32 {\n" + LONG_BODY + "    }\n", "unsafe")
        self.refuses("    const fn m(&self) -> u32 {\n" + LONG_BODY + "    }\n", "const")
        self.refuses('    extern "C" fn m(&self) -> u32 {\n' + LONG_BODY + "    }\n", "extern")

    def test_refuses_an_inherent_impl(self):
        path = self.write("write.rs", store_with("    fn m(&self) -> u32 {\n" + LONG_BODY + "    }\n", "impl PgStore"))
        code, out, err = run("delegate", path, "--impl", "impl PgStore", "--into", "area", "--item", "m")
        self.assertEqual(code, 1)
        self.assertIn("split", err)


# Production code beside tests and a helper that only the tests build.
TEST_ONLY = "pub fn production() -> u32 {\n    1\n}\n\n#[test]\nfn t_one() {}\n\n#[test]\nfn t_two() {}\n\n#[cfg(test)]\nfn helper() {}\n"


@unittest.skipUnless(HAVE_GIT and HAVE_RUSTFMT, "needs git and rustfmt")
class M3VerifyTest(Tmp):
    def fmt_all(self):
        for d, _dirs, files in os.walk(self.root):
            if ".git" in d.split(os.sep):
                continue
            for f in files:
                if f.endswith(".rs"):
                    r = subprocess.run(["rustfmt", "--edition", "2024", os.path.join(d, f)], capture_output=True, text=True)
                    self.assertEqual(r.returncode, 0, r.stderr)

    def verify(self, base, rel="engine.rs", *more):
        return run("verify", "--base", base, "--no-cargo", *more, self.p(rel))

    def passes(self, base, rel="engine.rs"):
        code, out, err = self.verify(base, rel)
        self.assertEqual(code, 0, out + err)
        self.assertIn("verify ok", out)
        return out

    def fails_after(self, base, rel, old, new, root="engine.rs"):
        text = self.read(rel)
        self.assertEqual(text.count(old), 1, (rel, old))
        self.write(rel, text.replace(old, new))
        code, out, err = self.verify(base, root)
        self.assertEqual(code, 1, out + err)
        return out + err

    def inherent_split(self):
        self.write("engine.rs", IMPLS)
        base = self.commit_all()
        code, out, err = run("split", self.p("engine.rs"), "--into", "reading", "--impl", IMPL, "--span", "read..local", "--doc", "Reading.")
        self.assertEqual(code, 0, err)
        return base

    def delegation(self):
        self.write("engine.rs", DELEGATE)
        base = self.commit_all()
        code, out, err = run("delegate", self.p("engine.rs"), "--impl", TRAIT_IMPL, "--into", "area", "--span", "count..make", "--doc", "Area.")
        self.assertEqual(code, 0, err)
        return base

    def vis_move(self):
        self.write("engine.rs", IMPLS)
        base = self.commit_all()
        code, out, err = run("split", self.p("engine.rs"), "--into", "area", "--vis", "--span", "production..helper", "--doc", "Area.")
        self.assertEqual(code, 0, err)
        return base

    def test_passes_on_a_pub_in_glob_and_on_an_append_that_widened_the_glob(self):
        self.write("src/a/b.rs", "fn marker() {}\n\npub(in crate::x) enum E {\n    V,\n}\n\nfn p() {}\n\npub fn q() {}\n")
        base = self.commit_all()
        path = self.p("src/a/b.rs")
        self.assertEqual(run("split", path, "--into", "area", "--vis", "--item", "E")[0], 0)
        self.assertIn("pub(in crate::x) use area::*;", self.read("src/a/b.rs"))
        self.passes(base, "src/a/b.rs")
        self.assertEqual(run("split", path, "--into", "more", "--vis", "--item", "p")[0], 0)
        self.assertEqual(run("split", path, "--into", "more", "--vis", "--item", "q", "--append")[0], 0)
        self.assertIn("pub use more::*;", self.read("src/a/b.rs"))
        self.passes(base, "src/a/b.rs")

    def test_passes_on_an_inherent_split_as_written_and_after_rustfmt(self):
        base = self.inherent_split()
        out = self.passes(base)
        self.assertIn("members", out)
        self.fmt_all()
        self.passes(base)

    def test_passes_on_a_whole_inherent_block_move(self):
        self.write("engine.rs", IMPLS)
        base = self.commit_all()
        self.assertEqual(run("split", self.p("engine.rs"), "--into", "all", "--impl", IMPL, "--span", "new..LIMIT", "--doc", "All.")[0], 0)
        self.passes(base)
        self.fmt_all()
        self.passes(base)

    def test_passes_on_a_whole_trait_impl_move(self):
        self.write("engine.rs", IMPLS)
        base = self.commit_all()
        code, out, err = run("split", self.p("engine.rs"), "--into", "dbg", "--vis", "--item", "impl fmt::Debug for Engine<'_, ()>", "--doc", "Dbg.")
        self.assertEqual(code, 0, err)
        self.passes(base)
        self.fmt_all()
        self.passes(base)

    def test_passes_on_a_delegation_and_counts_it(self):
        base = self.delegation()
        out = self.passes(base)
        self.assertIn("delegated 5", out)
        self.fmt_all()
        out = self.passes(base)
        self.assertIn("delegated 5", out)

    def test_passes_on_a_vis_move_with_its_glob(self):
        base = self.vis_move()
        self.assertIn("pub use area::*;", self.read("engine.rs"))
        self.passes(base)
        self.fmt_all()
        self.passes(base)

    def test_passes_with_vis_scopes_resolved_under_src(self):
        self.write("src/a/b.rs", "//! B.\n\nfn private_fn() {}\n\npub(super) fn sup_fn() {}\n\npub fn pub_fn() {}\n")
        base = self.commit_all()
        code, out, err = run("split", self.p("src/a/b.rs"), "--into", "area", "--vis", "--span", "private_fn..pub_fn", "--doc", "A.")
        self.assertEqual(code, 0, err)
        self.assertIn("pub(in crate::a) fn sup_fn", self.read("src/a/b/area.rs"))
        self.passes(base, "src/a/b.rs")
        self.fails_after(base, "src/a/b/area.rs", "pub(in crate::a) fn sup_fn", "pub(in crate::z) fn sup_fn", "src/a/b.rs")

    def test_a_block_that_stayed_is_not_paired_with_its_twin_in_a_child_read_before_it(self):
        self.write("engine.rs", "mod early;\n\npub struct Engine;\n\nimpl Engine {\n    fn a(&self) {}\n\n    fn b(&self) {}\n}\n")
        self.write("engine/early.rs", "//! Early.\n")
        base = self.commit_all()
        code, out, err = run("split", self.p("engine.rs"), "--into", "later", "--impl", "impl Engine", "--item", "a", "--doc", "L.")
        self.assertEqual(code, 0, err)
        self.assertIn("mod early;\nmod later;\n", self.read("engine.rs"))
        self.passes(base)

    def test_fails_on_one_changed_token_in_a_moved_member(self):
        base = self.inherent_split()
        report = self.fails_after(base, "engine/reading.rs", "super::local() + 1", "super::local() + 2")
        self.assertIn("read", report)

    def test_fails_on_a_widened_visibility(self):
        base = self.inherent_split()
        report = self.fails_after(base, "engine/reading.rs", "pub(in super::super) fn read", "pub(crate) fn read")
        self.assertIn("visibility", report)

    def test_fails_on_a_narrowed_visibility(self):
        base = self.vis_move()
        report = self.fails_after(base, "engine/area.rs", "pub(super) fn helper", "pub(self) fn helper")
        self.assertIn("visibility", report)

    def test_fails_on_a_hand_edited_delegate(self):
        base = self.delegation()
        self.fails_after(base, "engine.rs", "self.count_impl(ev, x)", "self.count_impl(ev, x).await")
        self.write("engine.rs", self.read("engine.rs").replace("self.count_impl(ev, x).await", "self.count_impl(ev, x)"))
        self.passes(base)
        report = self.fails_after(base, "engine.rs", "self.count_impl(ev, x)", "self.count_impl(x, ev)")
        self.assertIn("count", report)

    def test_fails_when_a_body_was_renamed_to_another_name(self):
        base = self.delegation()
        self.fails_after(base, "engine/area.rs", "async fn count_impl(", "async fn count_other(")

    def test_fails_when_a_delegated_body_is_not_pub_super(self):
        base = self.delegation()
        self.fails_after(base, "engine/area.rs", "pub(super) async fn count_impl(", "pub(crate) async fn count_impl(")

    def test_fails_on_a_missing_glob_for_a_pub_item(self):
        base = self.vis_move()
        report = self.fails_after(base, "engine.rs", "pub use area::*;\n", "")
        self.assertIn("glob", report)

    def test_fails_on_a_glob_narrower_than_a_pub_item(self):
        base = self.vis_move()
        report = self.fails_after(base, "engine.rs", "pub use area::*;\n", "pub(crate) use area::*;\n")
        self.assertIn("glob", report)

    def test_fails_when_a_member_moved_into_a_block_with_another_cfg(self):
        base = self.inherent_split()
        self.fails_after(base, "engine/reading.rs", "#[cfg(unix)]\nimpl<'a, S>", "#[cfg(windows)]\nimpl<'a, S>")

    def test_fails_on_a_new_block_with_docs(self):
        base = self.inherent_split()
        report = self.fails_after(base, "engine/reading.rs", "#[cfg(unix)]\nimpl<'a, S>", "/// New docs.\n#[cfg(unix)]\nimpl<'a, S>")
        self.assertIn("docs", report)

    def test_fails_when_the_base_block_loses_its_docs_or_attributes(self):
        base = self.inherent_split()
        self.fails_after(base, "engine.rs", "/// Docs of the block.\n", "")

    def test_fails_when_a_block_is_left_empty(self):
        base = self.inherent_split()
        text = self.read("engine.rs")
        start = text.index("    /// Makes one.")
        end = text.index("    const LIMIT: u32 = 3;\n") + len("    const LIMIT: u32 = 3;\n")
        self.write("engine.rs", text[:start] + text[end:])
        code, out, err = self.verify(base)
        self.assertEqual(code, 1, out + err)

    def test_fails_on_a_new_block_in_an_existing_module(self):
        base = self.inherent_split()
        text = self.read("engine.rs")
        self.write("engine.rs", text + "\n#[cfg(unix)]\nimpl<'a, S> Engine<'a, S>\nwhere\n    S: Clone + fmt::Debug,\n    'a: 'static,\n{\n    fn extra(&self) {}\n}\n")
        code, out, err = self.verify(base)
        self.assertEqual(code, 1, out + err)

    def test_fails_when_a_new_module_is_declared_under_test_but_holds_production_items(self):
        base = self.vis_move()
        original = self.read("engine.rs")
        for decl in ("#[cfg(test)]\nmod area;", "#[cfg(all(test, unix))]\nmod area;"):
            with self.subTest(decl=decl):
                self.write("engine.rs", original)
                report = self.fails_after(base, "engine.rs", "mod area;", decl)
                self.assertIn("area", report)
                self.assertIn("production", report)

    def test_fails_when_a_new_module_is_declared_with_anything_but_mod_name(self):
        base = self.vis_move()
        original = self.read("engine.rs")
        for decl in (
            "pub mod area;",
            "pub(crate) mod area;",
            "pub(super) mod area;",
            "#[allow(clippy::all, unused)]\nmod area;",
            "#[macro_use]\nmod area;",
            "#[doc(hidden)]\nmod area;",
            '#[doc = "Docs."]\nmod area;',
            '#[cfg_attr(test, path = "evil.rs")]\nmod area;',
            "#[cfg_attr(unix, allow(unused))]\nmod area;",
            "/// Docs.\nmod area;",
            "// A note.\nmod area;",
            "/* A note. */\nmod area;",
        ):
            with self.subTest(decl=decl):
                self.write("engine.rs", original)
                report = self.fails_after(base, "engine.rs", "mod area;", decl)
                self.assertIn("area", report)

    def test_a_cfg_attr_that_expands_to_a_path_is_refused_on_any_module(self):
        # the base has it too, so the module header is unchanged and the file is the base's: only the attribute shows it
        self.write("engine.rs", '#[cfg_attr(test, path = "early.rs")]\nmod early;\n\nfn f() {}\n')
        self.write("engine/early.rs", "//! Early.\n")
        base = self.commit_all()
        code, out, err = self.verify(base)
        self.assertEqual(code, 1, out + err)
        self.assertIn("path", out + err)
        self.assertIn("early", out + err)

    def test_fails_when_a_new_module_file_carries_a_test_or_allow_inner_attribute_over_production_items(self):
        base = self.vis_move()
        original = self.read("engine/area.rs")
        for attr in ("#![cfg(test)]", "#![cfg(all(test, unix))]", "#![allow(unused)]"):
            with self.subTest(attr=attr):
                self.write("engine/area.rs", original)
                report = self.fails_after(base, "engine/area.rs", "use super::*;", attr + "\n\nuse super::*;")
                self.assertIn("area", report)

    def test_a_test_only_new_module_may_be_declared_or_marked_under_test(self):
        self.write("engine.rs", TEST_ONLY)
        base = self.commit_all()
        self.assertEqual(run("split", self.p("engine.rs"), "--into", "area", "--span", "t_one..helper", "--doc", "T.")[0], 0)
        self.passes(base)
        decl = self.read("engine.rs")
        self.write("engine.rs", decl.replace("mod area;", "#[cfg(test)]\nmod area;"))
        self.passes(base)
        self.write("engine.rs", decl)
        area = self.read("engine/area.rs")
        self.write("engine/area.rs", area.replace("use super::*;", "#![cfg(test)]\n\nuse super::*;", 1))
        self.passes(base)

    def test_a_new_module_under_test_with_a_plain_item_is_refused(self):
        self.write("engine.rs", TEST_ONLY + "\nfn plain() {}\n")
        base = self.commit_all()
        self.assertEqual(run("split", self.p("engine.rs"), "--into", "area", "--span", "t_one..plain", "--doc", "T.")[0], 0)
        self.passes(base)
        report = self.fails_after(base, "engine.rs", "mod area;", "#[cfg(test)]\nmod area;")
        self.assertIn("plain", report)

    def test_fails_on_a_doc_comment_or_attribute_above_a_delegate(self):
        base = self.delegation()
        original = self.read("engine.rs")
        for lead in ("    /// A doc.\n", "    // A note.\n", "    #[inline]\n", "    /** A doc. */\n"):
            with self.subTest(lead=lead):
                self.write("engine.rs", original)
                report = self.fails_after(base, "engine.rs", "    fn name(&self) -> &str {", lead + "    fn name(&self) -> &str {")
                self.assertIn("name", report)

    def test_fails_on_a_comment_inside_a_delegate(self):
        base = self.delegation()
        report = self.fails_after(base, "engine.rs", "        self.name_impl()\n", "        // A note.\n        self.name_impl()\n")
        self.assertIn("name", report)
        self.assertIn("comment", report)

    def test_selfcheck_parses_every_impl_body(self):
        self.write("engine.rs", IMPLS)
        code, out, err = run("selfcheck", self.p("engine.rs"))
        self.assertEqual(code, 0, out + err)
        self.assertIn("2 impl bodies", out)
        self.write("bad.rs", "impl X {\n    fn ok(&self) {}\n\n    not an item at all;\n}\n")
        code, out, err = run("selfcheck", self.p("bad.rs"))
        self.assertEqual(code, 1, out + err)
        self.assertIn("bad.rs:4", err)


E2E_LIB = '''//! Demo store.

use std::collections::HashMap;

#[allow(async_fn_in_trait)]
pub trait Store {
    async fn total(&self, ev: &[u8], tag: &str) -> usize;
    async fn label(&self, extra: Option<HashMap<String, u32>>) -> String;
    fn kind(&self) -> &'static str;
    async fn make(base: u32) -> u32;
}

pub struct Mem {
    n: u32,
}

impl Mem {
    pub fn new(n: u32) -> Self {
        Mem { n }
    }

    fn bump(&self) -> u32 {
        let a = self.n;
        let b = a + 1;
        b * 3
    }

    fn dbl(&self) -> u32 {
        let one = self.bump();
        let two = one * 2;
        two + 1
    }
}

impl Store for Mem {
    async fn total(&self, ev: &[u8], tag: &str) -> usize {
        let n = ev.len() + tag.len();
        let extra = self.dbl() as usize;
        let sum = n + extra;
        sum + helper()
    }

    async fn label(&self, extra: Option<HashMap<String, u32>>) -> String {
        let n = extra.map_or(0, |m| m.len());
        let b = self.bump();
        let mut text = format!("{n}-{b}-{}", helper());
        text.push('!');
        text
    }

    fn kind(&self) -> &'static str {
        let a = 1;
        let b = a + self.n;
        if b > 0 {
            "mem"
        } else {
            "none"
        }
    }

    async fn make(base: u32) -> u32 {
        let a = base + 1;
        let b = a * 2;
        let c = b + helper() as u32;
        c + 1
    }
}

fn helper() -> usize {
    let a = Mem::new(1).n as usize;
    a + 1
}

pub fn exported() -> u32 {
    7
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_on<F: Future>(f: F) -> F::Output {
        let mut f = std::pin::pin!(f);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn totals() {
        let m = Mem::new(1);
        assert_eq!(block_on(m.total(&[1, 2, 3], "ab")), 20);
        assert_eq!(block_on(Mem::make(3)), 11);
    }

    #[test]
    fn labels() {
        let m = Mem::new(1);
        assert_eq!(block_on(m.label(None)), "0-6-2!");
        assert_eq!(m.kind(), "mem");
        assert_eq!(exported(), 7);
    }
}
'''


@unittest.skipUnless(HAVE_GIT and HAVE_RUSTFMT and HAVE_CARGO, "needs git, rustfmt and cargo")
class M3EndToEndTest(Tmp):
    def cargo(self, *args):
        r = subprocess.run(["cargo", *args], cwd=self.root, capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, "cargo %s:\n%s%s" % (" ".join(args), r.stdout[-1500:], r.stderr[-3000:]))

    def test_delegate_split_impl_and_split_vis_build_lint_test_and_verify(self):
        self.write(
            "Cargo.toml",
            '[package]\nname = "splitm3"\nversion = "0.0.0"\nedition = "2024"\n\n[lib]\npath = "src/lib.rs"\n',
        )
        self.write(".gitignore", "target/\nCargo.lock\n")
        lib = self.write("src/lib.rs", E2E_LIB)
        self.cargo("fmt")
        base = self.commit_all()
        self.cargo("test", "--offline", "-q")
        steps = [
            ("delegate", lib, "--impl", "impl Store for Mem", "--into", "store_bodies", "--span", "total..make", "--doc", "Store bodies."),
            ("split", lib, "--into", "inherent", "--impl", "impl Mem", "--span", "bump..dbl", "--doc", "Inherent."),
            ("split", lib, "--into", "free", "--vis", "--span", "helper..exported", "--doc", "Free."),
        ]
        for step in steps:
            code, out, err = run(*step)
            self.assertEqual(code, 0, (step, err))
        self.cargo("fmt")
        self.cargo("clippy", "--offline", "--all-targets", "--", "-D", "warnings")
        self.cargo("test", "--offline", "-q")
        code, out, err = run("verify", "--base", base, "--crate", "splitm3", lib)
        self.assertEqual(code, 0, out + err)
        self.assertIn("verify ok", out)
        self.assertIn("delegated 3", out)  # `kind` is short once rustfmt has put its if/else on one line
        self.assertIn("cargo 2/2", out)


if __name__ == "__main__":
    unittest.main()
