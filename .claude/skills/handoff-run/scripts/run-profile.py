#!/usr/bin/env python3
"""How the agents of /handoff-run runs spend their turns: what they read and through which tool, how long
they take to make a first edit, how often they run cargo, and how often a hook refuses them.

  python3 .claude/skills/handoff-run/scripts/run-profile.py --item MOD-114     # one item, by stage
  python3 .claude/skills/handoff-run/scripts/run-profile.py --days 9           # every item of the last 9 days
  python3 .claude/skills/handoff-run/scripts/run-profile.py --days 9 --tsv

token-usage.py says what a run cost; this says why. One row per stage (the same stages and item detection as
token-usage.py, which it loads):

  AGENTS      agents of that stage             COST_M   median cost per agent, input-equivalent millions
  TURNS       median API turns per agent       EDIT@    median share of an agent's turns before its first edit
  CARGO       median commands per agent that run cargo (task-check.py counts as one)
  REFUSED     Gortex hook refusals per agent (mean)
  REREAD      share of Read bytes spent on a file that agent had already read
  then the share of everything the agents read (tool result bytes), by how it was read:
  PACK        brief-pack.py output             GORTEX   Gortex MCP reads and searches
  GITSED      git show / git grep / sed / grep / cat / awk windows
  READ        the native Read tool             BUILD    cargo and task-check output
  OTHER       everything else (other shell commands, sub-agent results, structured output)

Baseline, implementers on sette over the ten days to 2026-11-26, before brief-pack.py and task-check.py
(285 agents, this script's own figures): COST_M 1.09, TURNS 62, EDIT@ 47%, CARGO 12, REFUSED 0.8, REREAD 37%,
GITSED 78%, READ 13%, GORTEX 2%, BUILD 5%, PACK 0%. Plan and fact-check agents there: GITSED 45% and 98%.

In code mode a script's result holds what its in-script calls returned, so a script is classed by what its
code does (the first match of: brief-pack, cargo or task-check, Gortex, git/sed reads). Shares are of bytes,
which track tokens closely enough to compare runs; they are not token counts.
"""
import argparse
import collections
import datetime
import glob
import importlib.util
import json
import os
import re
import statistics
import sys

HERE = os.path.dirname(os.path.abspath(globals().get('__file__') or '.'))
if not os.path.exists(os.path.join(HERE, 'token-usage.py')):   # piped in over ssh: take the checkout's copy
    HERE = os.path.join(os.getcwd(), '.claude', 'skills', 'handoff-run', 'scripts')
_spec = importlib.util.spec_from_file_location('token_usage', os.path.join(HERE, 'token-usage.py'))
TU = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(TU)

CLASSES = ('pack', 'gortex', 'gitsed', 'read', 'build', 'other')
SHELL_READ = re.compile(r'\bgit\s+(?:-C\s+\S+\s+)?(?:show|grep|diff|log|blame)\b|\bsed\s+-n\b|\b(?:grep|rg|cat|awk|head|tail)\b')
BUILD = re.compile(r'\bcargo\b|task-check\.py')


def klass(name, inp):
    """(class, runs cargo, is an edit) of one tool call."""
    text = ''
    if name in ('Bash', 'run_command'):
        text = inp.get('command') or inp.get('CommandLine') or ''
    elif name == 'REPL':
        text = inp.get('code') or ''
    if name in ('Edit', 'Write', 'NotebookEdit', 'edit_file', 'write_file'):
        return 'other', False, True
    if name.startswith('mcp__gortex') or name.startswith('gortex__'):
        op = inp.get('operation') or ''
        return 'gortex', False, name.endswith(('__edit', '__refactor')) and op != 'plan'
    if name in ('Read', 'read_file'):
        return 'read', False, False
    if text:
        edit = name == 'REPL' and bool(re.search(r'\b(?:edit|write)\s*\(', text))
        if 'brief-pack.py' in text:
            return 'pack', False, edit
        if BUILD.search(text):
            return 'build', True, edit
        if 'mcp__gortex' in text or 'gortex__' in text:
            return 'gortex', False, edit
        if SHELL_READ.search(text):
            return 'gitsed', False, edit
        return 'other', False, edit
    return 'other', False, False


def profile(path):
    """One transcript -> counters, or None when it holds no API turn."""
    seen, ids, read_files = set(), {}, collections.Counter()
    last_script = 'other'   # code mode: a script's output arrives as the result of the Poll that follows it
    c = collections.Counter()
    first_edit = None
    with open(path, errors='replace') as fh:
        for line in fh:
            try:
                d = json.loads(line)
            except ValueError:
                continue
            m = d.get('message') or {}
            content = m.get('content')
            if d.get('type') == 'assistant':
                u = m.get('usage')
                if u and m.get('model') != '<synthetic>':
                    k = m.get('id') or d.get('uuid')
                    if k not in seen:
                        seen.add(k)
                        c['turns'] += 1
                        c['cost'] += ((u.get('input_tokens') or 0) + 1.25 * (u.get('cache_creation_input_tokens') or 0)
                                      + 0.1 * (u.get('cache_read_input_tokens') or 0) + 5 * (u.get('output_tokens') or 0))
                for x in content if isinstance(content, list) else []:
                    if isinstance(x, dict) and x.get('type') == 'tool_use':
                        inp = x.get('input') or {}
                        kind, cargo, edit = klass(x.get('name') or '', inp)
                        if x.get('name') == 'REPL':
                            last_script = kind
                        elif x.get('name') == 'Poll':
                            kind = last_script
                        if edit and str(inp.get('file_path') or '').startswith('/tmp/'):
                            edit = False   # a scratch file, as a verifier writes
                        ids[x.get('id')] = (kind, x.get('name'), inp.get('file_path'))
                        c['cargo'] += cargo
                        if edit and first_edit is None:
                            first_edit = c['turns']
            elif d.get('type') == 'user' and isinstance(content, list):
                for x in content:
                    if not (isinstance(x, dict) and x.get('type') == 'tool_result'):
                        continue
                    kind, name, fpath = ids.get(x.get('tool_use_id'), ('other', '', None))
                    body = json.dumps(x.get('content'))
                    if '[Gortex] BLOCKED' in body or 'PreToolUse:' in body and 'hook error' in body:
                        c['refused'] += 1
                    c['b_' + kind] += len(body)
                    if kind == 'read' and fpath:
                        if read_files[fpath]:
                            c['reread'] += len(body)
                        read_files[fpath] += 1
    if not c['turns']:
        return None
    c['edit_at'] = -1 if first_edit is None else round(100 * first_edit / c['turns'])
    return c


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--item', help='only this item, e.g. MOD-114')
    ap.add_argument('--days', type=float, default=14, help='sessions touched in the last N days (default 14)')
    ap.add_argument('--project-dir', default=None, help="transcript directory (default: this repo's)")
    ap.add_argument('--tsv', action='store_true')
    a = ap.parse_args()
    root = a.project_dir or TU.project_dir()
    if not os.path.isdir(root):
        sys.exit('run-profile: no transcripts at %s (pass --project-dir)' % root)
    cut = datetime.datetime.now().timestamp() - a.days * 86400
    stages = collections.defaultdict(list)
    for main_path in glob.glob(os.path.join(root, '*.jsonl')):
        sid = os.path.basename(main_path)[:-6]
        subs = glob.glob(os.path.join(root, sid, 'subagents', '**', '*.jsonl'), recursive=True)
        subs = [p for p in subs if os.path.basename(p) != 'journal.jsonl']
        if max(os.path.getmtime(p) for p in [main_path] + subs) < cut:
            continue
        item = TU.scan(main_path)[2] or '-'
        if a.item and item != a.item:
            continue
        for stage, p in [('main', main_path)] + [(TU.label_of(sp)[0], sp) for sp in subs]:
            got = profile(p)
            if got:
                stages[stage].append(got)
    if not stages:
        sys.exit('run-profile: nothing matched')
    head = ['STAGE', 'AGENTS', 'COST_M', 'TURNS', 'EDIT@', 'CARGO', 'REFUSED', 'REREAD'] + [k.upper() for k in CLASSES]
    table = []
    for stage, rows in sorted(stages.items(), key=lambda kv: -sum(r['cost'] for r in kv[1])):
        total = sum(r['b_' + k] for r in rows for k in CLASSES) or 1
        read = sum(r['b_read'] for r in rows)
        edits = [r['edit_at'] for r in rows if r['edit_at'] >= 0]
        table.append([
            stage, str(len(rows)), '%.2f' % (statistics.median(r['cost'] for r in rows) / 1e6),
            '%d' % statistics.median(r['turns'] for r in rows),
            ('%d%%' % statistics.median(edits)) if edits else '-',
            '%d' % statistics.median(r['cargo'] for r in rows),
            '%.1f' % (sum(r['refused'] for r in rows) / len(rows)),
            ('%d%%' % (100 * sum(r['reread'] for r in rows) / read)) if read else '-',
        ] + ['%d%%' % round(100 * sum(r['b_' + k] for r in rows) / total) for k in CLASSES])
    if a.tsv:
        print('\n'.join('\t'.join(r) for r in [head] + table))
        return
    widths = [max(len(r[i]) for r in [head] + table) for i in range(len(head))]
    for r in [head] + table:
        print('  '.join(v.ljust(w) if i == 0 else v.rjust(w) for i, (v, w) in enumerate(zip(r, widths))))


if __name__ == '__main__':
    main()
