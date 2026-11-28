#!/usr/bin/env python3
"""Move insta snapshots with the tests that moved (CLEAN-15).

  python3 -I scripts/snap-move.py --crate PKG [--dry-run] [--root DIR] [--] ARGS...

A test moved into a child module or a child directory is named by insta after its new module path and
kept in a snapshots/ directory beside the new file, so its snapshot has to be renamed. This runs
  cargo test -p PKG --all-features ARGS...
with INSTA_UPDATE=new, which makes every missing or changed snapshot write <name>.snap.new where insta
expects it. Each such file is paired with the one tracked .snap of the same crate whose test-name part (the
text after the last "__", insta's -N repeat suffix included) is equal and whose body is byte-equal (the text
after the header's closing "---"; the header fields source, assertion_line and expression are ignored). The
old file is then moved onto the new name with git mv (header untouched, directories created) and the .snap.new
is deleted. The same tests run again with INSTA_UPDATE=no; their exit code is this tool's.

Nothing is moved unless every .snap.new has exactly one match and no two share one: an unmatched file means a
snapshot changed (a behaviour change, not a move), two matches mean the pairing is ambiguous. Every refusal
removes the .snap.new files this run made and changes nothing else. A .snap.new already present under the crate
at the start is refused. Names are never parsed from source: a snapshot name can be a variable.

--dry-run prints the moves, leaves the tree as it found it and skips the second run. Exit 0 on success (or the
second run's code), 1 on a refusal, 2 on a usage error. Python 3, standard library only.
"""

import argparse
import os
import subprocess
import sys


class SnapError(Exception):
    """A refusal."""


def split_snap(text):
    """(header, body) of a .snap file: the body is the text after the header's closing ---."""
    if not text.startswith("---\n"):
        return None, text
    end = text.find("\n---\n", 3)
    if end < 0:
        return text, ""
    return text[: end + 5], text[end + 5 :]


def test_name(path):
    """The test-name part of a snapshot file: the stem after the last __."""
    base = os.path.basename(path)
    for suffix in (".snap.new", ".snap"):
        if base.endswith(suffix):
            base = base[: -len(suffix)]
            break
    return base.rsplit("__", 1)[-1]


def read(path):
    with open(path, encoding="utf-8", newline="") as f:
        return f.read()


def find_new(crate_dir):
    found = []
    for d, dirs, files in os.walk(crate_dir):
        dirs[:] = [x for x in dirs if x not in ("target", ".git")]
        found += [os.path.join(d, f) for f in files if f.endswith(".snap.new")]
    return sorted(found)


def tracked_snaps(root, crate_rel):
    out = subprocess.run(["git", "-C", root, "ls-files", "-z", "--", crate_rel],
                         capture_output=True, check=True).stdout.decode("utf-8")
    return sorted(os.path.join(root, p) for p in out.split("\0") if p.endswith(".snap"))


def cargo_test(root, crate, args, mode):
    env = dict(os.environ, INSTA_UPDATE=mode)
    cmd = ["cargo", "test", "-p", crate, "--all-features", *args]
    p = subprocess.run(cmd, cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    return p.returncode, p.stdout.decode("utf-8", "replace")


def pair(news, olds, root):
    """{new: old} with exactly one tracked old per new and no old claimed twice, else SnapError."""
    rel = lambda p: os.path.relpath(p, root)
    by_name = {}
    for old in olds:
        by_name.setdefault(test_name(old), []).append((old, split_snap(read(old))[1]))
    problems, plan = [], {}
    for new in news:
        body = split_snap(read(new))[1]
        hits = [o for o, b in by_name.get(test_name(new), []) if b == body]
        if not hits:
            problems.append("%s: no tracked snapshot of this test name has this body (a changed "
                            "snapshot, not a move)" % rel(new))
        elif len(hits) > 1:
            problems.append("%s: ambiguous, %d tracked snapshots match: %s"
                            % (rel(new), len(hits), ", ".join(rel(h) for h in hits)))
        else:
            plan[new] = hits[0]
    claimed = {}
    for new, old in plan.items():
        claimed.setdefault(old, []).append(new)
    for old, owners in claimed.items():
        if len(owners) > 1:
            problems.append("%s is the match of %d new files: %s"
                            % (rel(old), len(owners), ", ".join(rel(o) for o in owners)))
    if problems:
        raise SnapError("\n".join(problems))
    return plan


def target_of(new):
    return new[: -len(".new")]


def run(args):
    root = os.path.abspath(args.root)
    crate_rel = os.path.join("crates", args.crate)
    crate_dir = os.path.join(root, crate_rel)
    if not os.path.isdir(crate_dir):
        raise SnapError("%s: no such crate directory" % crate_rel)
    rel = lambda p: os.path.relpath(p, root)

    stale = find_new(crate_dir)
    if stale:
        raise SnapError("a .snap.new is already there, settle it first (cargo insta reject, or delete):\n"
                        + "\n".join("  " + rel(p) for p in stale))

    code, output = cargo_test(root, args.crate, args.cargo_args, "new")
    news = find_new(crate_dir)
    try:
        if not news:
            if code != 0:
                sys.stdout.write(output)
                raise SnapError("cargo test failed without writing any snapshot (see its output above)")
            plan = {}
        else:
            plan = pair(news, tracked_snaps(root, crate_rel), root)
            for new in plan:
                dest = target_of(new)
                if os.path.exists(dest):
                    raise SnapError("%s: the new name is taken already" % rel(dest))
    except SnapError:
        for n in find_new(crate_dir):
            os.remove(n)
        raise

    if args.dry_run:
        for n in find_new(crate_dir):
            os.remove(n)
        for new, old in sorted(plan.items()):
            print("git mv %s %s" % (rel(old), rel(target_of(new))))
        if not plan:
            print("no moves")
        return 0

    for new, old in sorted(plan.items()):
        dest = target_of(new)
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        subprocess.run(["git", "-C", root, "mv", rel(old), rel(dest)], check=True)
        os.remove(new)
        print("moved %s -> %s" % (rel(old), rel(dest)))
    if not plan:
        print("no moves")
    code, output = cargo_test(root, args.crate, args.cargo_args, "no")
    sys.stdout.write(output)
    return code


def main(argv):
    argv = list(argv)
    rest = []
    if "--" in argv:
        at = argv.index("--")
        argv, rest = argv[:at], argv[at + 1 :]
    ap = argparse.ArgumentParser(prog="snap-move.py", description="Move insta snapshots with their tests.")
    ap.add_argument("--crate", required=True, help="the package, under crates/")
    ap.add_argument("--dry-run", action="store_true", help="print the moves, change nothing")
    ap.add_argument("--root", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."),
                    help="the repository root (default: the one this script is in)")
    ap.add_argument("cargo_args", nargs="*", help="arguments for cargo test, after --")
    args = ap.parse_args(argv)
    args.cargo_args += rest
    try:
        return run(args)
    except SnapError as e:
        print("snap-move: " + str(e), file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
