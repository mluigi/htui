#!/usr/bin/env python3
"""Group a plan's tasks into lanes that can run side by side.

  python3 .claude/skills/handoff-run/scripts/lanes.py .claude/plans/<name>.briefs
  python3 .claude/skills/handoff-run/scripts/lanes.py --json .claude/plans/<name>.briefs/T*.md

A lane is a set of tasks that must run one after another on one checkout. Two tasks share a lane when one
depends on the other, or when they own a common file: the file sets decide, never the plan's prose. Tasks in
different lanes share no file and no dependency, so their lanes can run at the same time in separate
worktrees and merge without a conflict (SKILL.md step 4, "Parallel lanes").

Read from each brief (one .md per task; its stem is the task key):
  - **Depends on**: T1, T2      task keys, a range "T1-T7" too; "none" for none. The word "serial" anywhere in
                                the bullet puts the task in the first lane.
  - **Files** ...: <paths>      every backticked path. No Files bullet, or one with no path, puts the task in
                                the first lane: a task without a file list is never parallel.
Paths that tie tasks together beyond equality: a Cargo.toml also owns Cargo.lock; every file under a
migrations/ directory counts as one (the numbers must not collide); a glob owns its directory.

A plan whose tasks all hang off a foundation is one lane as it stands. Then the foundation tasks are taken
out one at a time, most-depended-on first, for as long as the rest is still one lane: they are the trunk, run
serially first, and the lanes are what can run side by side once the trunk has landed. --done names tasks
that have landed already (they tie nothing together any more).

A plan that is one lane even so may still have steps where two tasks wait on the same finished work and share
no file. Those are printed as waves: dependency levels, each split into groups by file overlap. A wave with
two groups can run them side by side, merged before the next wave starts.

Output: the trunk if there is one, then one line per lane, tasks in plan order, the largest lane first (it
stays on the item's checkout). Exit 0 always; one lane and no trunk means the plan is serial.
"""
import argparse
import glob
import json
import os
import re
import sys

TICK = chr(96)
PATHISH = re.compile(r'^[\w./*-]+/[\w./*-]+$|^[\w-]+\.(?:toml|lock|md|rs|json|yaml|sql|sh|py)$')


def bullet(text, label):
    out, on = [], False
    for line in text.splitlines():
        if re.match(r'^\s*[-*]\s+\*\*' + label + r'\*\*', line):
            on = True
        elif on and (re.match(r'^[-*]\s+\*\*', line) or line.startswith('#')):
            break
        if on:
            out.append(line)
    return '\n'.join(out)


def natural(key):
    return [int(x) if x.isdigit() else x for x in re.split(r'(\d+)', key)]


def owned(text):
    files = set()
    for tok in re.findall(TICK + r'([^' + TICK + r'\n]+)' + TICK, bullet(text, 'Files')):
        tok = tok.strip()
        if not PATHISH.match(tok) or '/' not in tok and '.' not in tok:
            continue
        if '*' in tok:
            tok = tok.split('*', 1)[0].rstrip('/') + '/'
        if '/migrations/' in tok or tok.startswith('migrations/'):
            tok = tok.split('migrations/', 1)[0] + 'migrations/'
        files.add(tok)
        if os.path.basename(tok) == 'Cargo.toml':
            files.add('Cargo.lock')
    return files


def depends(text, keys):
    """(dependencies among keys, marked serial, has a Depends on bullet)."""
    b = bullet(text, 'Depends on')
    deps = set(re.findall(r'\b[A-Z]+\d+[a-z]?\b', b))
    for m in re.finditer(r'\b([A-Z]+)(\d+)\s*[-–—]\s*(?:[A-Z]+)?(\d+)\b', b):
        for n in range(int(m.group(2)), int(m.group(3)) + 1):
            deps.add('%s%d' % (m.group(1), n))
    return {d for d in deps if d in keys}, bool(re.search(r'\bserial\b', b, re.I)), bool(b.strip())


def overlap(a, b):
    return sorted(x for x in a if any(x == y or x.endswith('/') and y.startswith(x)
                                      or y.endswith('/') and x.startswith(y) for y in b))


def split(keys, files, deps, pinned, done):
    """Lanes over the tasks not in done: a dependency on a done task and a done task's files tie nothing."""
    rest = [k for k in keys if k not in done]
    parent = {k: k for k in rest}
    why = []

    def find(k):
        while parent[k] != k:
            parent[k] = parent[parent[k]]
            k = parent[k]
        return k

    def join(a, b, reason):
        ra, rb = find(a), find(b)
        if ra != rb:
            parent[max(ra, rb, key=natural)] = min(ra, rb, key=natural)
            why.append('%s + %s: %s' % (a, b, reason))

    for k in rest:
        for d in sorted(deps[k] - done, key=natural):
            join(d, k, 'depends on')
    first = next((k for k in rest if k in pinned), None)
    for k in rest:
        if k in pinned and k != first:
            join(first, k, pinned[k])
    for i, a in enumerate(rest):
        for b in rest[i + 1:]:
            both = overlap(files[a], files[b])
            if both:
                join(a, b, 'both own ' + both[0])
    groups = {}
    for k in rest:
        groups.setdefault(find(k), []).append(k)
    return sorted(groups.values(), key=lambda g: (-len(g), natural(g[0]))), why


def plan(paths, done=()):
    briefs = {}
    for p in paths:
        with open(p, encoding='utf-8', errors='replace') as fh:
            briefs[os.path.splitext(os.path.basename(p))[0]] = fh.read()
    keys = sorted(briefs, key=natural)
    files, deps, pinned = {}, {}, {}
    for k in keys:
        files[k] = owned(briefs[k])
        deps[k], serial, listed = depends(briefs[k], set(keys))
        if serial:
            pinned[k] = 'marked serial'
        elif not files[k]:
            pinned[k] = 'no file list'
        elif not listed:
            pinned[k] = 'no Depends on bullet'
    after = {k: set() for k in keys}          # transitive dependents
    for k in keys:
        stack = list(deps[k])
        while stack:
            d = stack.pop()
            if k not in after[d]:
                after[d].add(k)
                stack += deps[d]
    trunk = [k for k in keys if k in done]
    done = set(trunk)
    lanes, why = split(keys, files, deps, pinned, done)
    # One lane: take foundation tasks out, one at a time, while that might let the rest come apart.
    tried = list(trunk)
    while len(lanes) == 1 and len(lanes[0]) > 1:
        ready = [k for k in lanes[0] if deps[k] <= set(tried) and k not in pinned and after[k]]
        if not ready:
            break
        tried.append(max(ready, key=lambda k: (len(after[k]), [-x if isinstance(x, int) else 0 for x in natural(k)])))
        lanes, why = split(keys, files, deps, pinned, set(tried))
    if len(lanes) > 1:
        trunk = tried
    else:
        lanes, why = split(keys, files, deps, pinned, done)
    return trunk, lanes, why, waves(keys, files, deps, pinned, done)


def waves(keys, files, deps, pinned, done):
    """Dependency levels of the tasks not done; within a level, tasks that share a file form one group.
    Empty when a task is pinned (no file list, no Depends on bullet, marked serial): then nothing is known."""
    rest = [k for k in keys if k not in done]
    if any(k in pinned for k in rest):
        return []
    level = {}

    def depth(k, seen=()):
        if k not in level:
            level[k] = 1 + max([depth(d, seen + (k,)) for d in deps[k] if d in rest and d not in seen] or [0])
        return level[k]

    out = []
    for n in sorted({depth(k) for k in rest}):
        groups = []
        for k in [x for x in rest if level[x] == n]:
            hit = [g for g in groups if any(overlap(files[k], files[o]) for o in g)]
            merged = [k] + [o for g in hit for o in g]
            groups = [g for g in groups if g not in hit] + [sorted(merged, key=natural)]
        out.append(sorted(groups, key=lambda g: natural(g[0])))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('briefs', nargs='+', help='a briefs directory, or the brief files')
    ap.add_argument('--json', action='store_true')
    ap.add_argument('--done', default='', help='comma list of tasks already landed: they tie nothing together')
    ap.add_argument('-v', '--verbose', action='store_true', help='say what tied tasks together')
    a = ap.parse_args()
    paths = []
    for b in a.briefs:
        paths += sorted(glob.glob(os.path.join(b, '*.md'))) if os.path.isdir(b) else [b]
    if not paths:
        print('lanes: no brief found')
        return 2
    trunk, lanes, why, wv = plan(paths, {x.strip() for x in a.done.split(',') if x.strip()})
    if a.json:
        print(json.dumps({'trunk': trunk, 'lanes': lanes, 'waves': wv, 'why': why}))
        return 0
    if trunk:
        print('Trunk (serial, first, on the item checkout): ' + ' '.join(trunk))
    for i, lane in enumerate(lanes):
        print('Lane %s: %s' % (chr(ord('A') + i) if i < 26 else i + 1, ' '.join(lane)))
    print('%d lane(s) over %d task(s)%s' % (len(lanes), sum(map(len, lanes)),
                                            '' if len(lanes) > 1 else ': serial'))
    if len(lanes) == 1 and any(len(w) > 1 for w in wv):
        print('Waves (groups in one wave share no file and no dependency; merge them before the next wave):')
        for i, w in enumerate(wv):
            print('  %d: %s' % (i + 1, '  |  '.join(' '.join(g) for g in w)))
    if a.verbose:
        for w in why:
            print('  ' + w)
    return 0


if __name__ == '__main__':
    sys.exit(main())
