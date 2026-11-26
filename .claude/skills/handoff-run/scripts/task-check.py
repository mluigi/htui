#!/usr/bin/env python3
"""Run a task's checks in one command and print only what failed.

  python3 .claude/skills/handoff-run/scripts/task-check.py --brief .claude/plans/<name>.briefs/T1.md
  python3 .claude/skills/handoff-run/scripts/task-check.py --test "cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^items::/)'"
  python3 .claude/skills/handoff-run/scripts/task-check.py --brief <brief> -p htui-core --only clippy,fmt

One step per check: the task's own test commands, then for every crate named by a "-p <crate>" in those
commands (plus each -p given here) clippy with --all-features, clippy without, and rustfmt --check. A step
that passes prints one line. A step that fails prints its failing test names and compiler diagnostics and
the tail of its output, capped; the whole output of every step is kept in a log file whose path is printed.
Every step runs even after a failure, so one call tells everything. Exit 0 only when all passed.

--brief reads the test commands from the brief's "**Check**" bullet: every backticked span that starts with
"cargo". This is never the workspace gate: nothing here names --workspace unless a brief's check does.

A run is one command for the agent, so it costs one turn instead of one per cargo call. When it is likely to
pass four minutes, start it in the background with its output in a file and look at the file at intervals.
"""
import argparse
import os
import re
import subprocess
import sys
import tempfile
import time

TICK = chr(96)
STEPS = ('test', 'clippy', 'fmt')
SIGNAL = re.compile(
    r'^(error(\[E\d+\])?:|warning: unused|warning:|\s+--> |\s*FAIL |\s*SIGABRT|\s*SIGSEGV|\s*TIMEOUT '
    r'|test .* \.\.\. FAILED|failures:|---- .* ----|thread .* panicked|\s+Summary |test result: |Diff in )')


def checks_of(brief):
    """The cargo commands of a brief's **Check** bullet (the bullet and its indented continuation lines)."""
    with open(brief, encoding='utf-8', errors='replace') as fh:
        lines = fh.read().splitlines()
    out, on = [], False
    for line in lines:
        if re.match(r'^\s*[-*]\s+\*\*Check\*\*', line):
            on = True
        elif on and (not line.strip() or re.match(r'^\s*[-*]\s+\*\*', line) or line.startswith('#')):
            on = False
        if on:
            out.append(line)
    text = ' '.join(x.strip() for x in out)
    return [c.strip() for c in re.findall(TICK + r'([^' + TICK + r']+)' + TICK, text) if c.strip().startswith('cargo ')]


def crates_of(commands):
    found = []
    for c in commands:
        for m in re.finditer(r'(?:^|\s)(?:-p|--package)[ =]([A-Za-z0-9_-]+)', c):
            if m.group(1) not in found:
                found.append(m.group(1))
    return found


def run(name, cmd, logdir, tail, cap):
    path = os.path.join(logdir, re.sub(r'[^A-Za-z0-9]+', '-', name).strip('-') + '.log')
    began = time.time()
    with open(path, 'w') as log:
        code = subprocess.run(cmd, shell=True, stdout=log, stderr=subprocess.STDOUT).returncode
    took = int(time.time() - began)
    with open(path, errors='replace') as fh:
        text = fh.read().splitlines()
    summary = [l.strip() for l in text if re.match(r'^(\s+Summary |test result: )', l)]
    if code == 0:
        print('PASS %-28s %4ds  %s' % (name, took, '; '.join(summary)[:160]))
        return True
    print('FAIL %-28s %4ds  exit %d   $ %s' % (name, took, code, cmd))
    signal = [l for l in text if SIGNAL.match(l)]
    shown = []
    for l in signal[:cap]:
        if l not in shown:
            shown.append(l)
    for l in shown:
        print('  | ' + l[:300])
    if len(signal) > cap:
        print('  | ... %d more matching lines in the log' % (len(signal) - cap))
    print('  tail:')
    for l in text[-tail:]:
        print('  : ' + l[:300])
    print('  log: %s (%d lines; read a window of it, not the whole file)' % (path, len(text)))
    return False


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--brief', help="take the test commands from this brief's **Check** bullet")
    ap.add_argument('--test', action='append', default=[], help='a test command, verbatim (repeatable)')
    ap.add_argument('-p', '--package', action='append', default=[], help='a further crate for clippy and rustfmt')
    ap.add_argument('--only', help='comma list of: ' + ', '.join(STEPS))
    ap.add_argument('--tail', type=int, default=30, help='lines of a failing step printed from its end')
    ap.add_argument('--cap', type=int, default=60, help='diagnostic lines printed per failing step')
    a = ap.parse_args()
    only = [x.strip() for x in a.only.split(',')] if a.only else list(STEPS)
    bad = [x for x in only if x not in STEPS]
    if bad:
        ap.error('--only takes ' + ', '.join(STEPS) + '; got ' + ', '.join(bad))
    tests = list(a.test)
    if a.brief:
        found = checks_of(a.brief)
        if not found and not tests:
            print('task-check: %s has no cargo command in a **Check** bullet; pass each one with --test' % a.brief)
            return 2
        tests = found + tests
    crates = crates_of(tests)
    for p in a.package:
        if p not in crates:
            crates.append(p)
    plan = []
    if 'test' in only:
        plan += [('test %d' % (i + 1) if len(tests) > 1 else 'test', c) for i, c in enumerate(tests)]
    for c in crates:
        if 'clippy' in only:
            plan.append(('clippy %s all-features' % c, 'cargo clippy -p %s --all-features -- -D warnings' % c))
            plan.append(('clippy %s' % c, 'cargo clippy -p %s -- -D warnings' % c))
        if 'fmt' in only:
            plan.append(('fmt %s' % c, 'cargo fmt --check -p %s' % c))
    if not plan:
        print('task-check: nothing to run (no test command and no crate; give --brief, --test or -p)')
        return 2
    logdir = tempfile.mkdtemp(prefix='task-check-')
    ok = True
    for name, cmd in plan:
        ok = run(name, cmd, logdir, a.tail, a.cap) and ok
        sys.stdout.flush()
    print('ALL PASSED' if ok else 'FAILED (logs in %s)' % logdir)
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
