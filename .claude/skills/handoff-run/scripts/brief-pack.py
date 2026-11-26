#!/usr/bin/env python3
"""Print a task brief followed by the current source of the symbols it names.

  python3 .claude/skills/handoff-run/scripts/brief-pack.py .claude/plans/<name>.briefs/T1.md
  python3 .claude/skills/handoff-run/scripts/brief-pack.py --check .claude/plans/<name>.briefs/*.md

An implementer runs the first form once, as its first command, instead of reading the brief and then looking
for the code: the plan already knows which symbols a task touches, and a task spends about half its turns
finding them again. The second form is the main thread's, after it writes the briefs: exit 1 names every
entry that does not resolve.

The brief lists what to include in fenced blocks whose info string is "context", one entry per line:

    FENCEcontext
    crates/htui-agent/src/install/plan.rs :: plan, InstallPlan, Declared::read
    crates/htui-agent/src/install/run.rs :: L120-190
    crates/htui-agent/src/install/fetch.rs
    FENCE

  path :: name, name    Rust items by name (fn, struct, enum, trait, type, const, static, mod, macro_rules!,
                        union) with their doc comments and attributes; Type::name is that item inside an
                        impl or trait block of Type; "impl Type" is every impl block of Type.
  path :: L<a>-<b>      a line window.
  path                  the whole file when it is short, else an outline (its item signatures with lines).

A brief with no context block (one written before this script) still gets its code: the paths of its
"**Files**" bullet are taken as entries, each with the backticked names that follow it. Names that do not
resolve there are skipped without a NOT FOUND line (a Files bullet also names what the task will add), and a
path with no resolvable name gets an outline capped at --outline rows.

Symbols are resolved against the working tree at the moment the script runs, so a brief written before an
earlier task of the lane moved the code still finds it. Resolution is textual (no compiler, no index): it
works in a sandbox and in a worktree alike. A symbol longer than --max-symbol lines, and everything past the
--max-total budget, is listed with its exact line range instead of printed, to be read as a window.
"""
import argparse
import os
import re
import subprocess
import sys

TICK = chr(96)
ITEM = r'(?:fn|struct|enum|trait|type|const|static|mod|union|macro_rules!)'
QUAL = r'(?:pub(?:\([^)]*\))?\s+)?(?:default\s+)?(?:async\s+)?(?:const\s+)?(?:unsafe\s+)?(?:extern\s+"[^"]*"\s+)?'


def slurp(path):
    with open(path, encoding='utf-8', errors='replace') as fh:
        return fh.read()


def strip_code(lines):
    """Per line, the text with comments and string/char literal contents blanked, so brace counting is safe."""
    out, block, raw = [], 0, None
    for line in lines:
        buf, i, n = [], 0, len(line)
        while i < n:
            c = line[i]
            if raw is not None:
                end = line.find('"' + '#' * raw, i)
                if end < 0:
                    i = n
                else:
                    i = end + 1 + raw
                    raw = None
                continue
            if block:
                if line.startswith('*/', i):
                    block -= 1
                    i += 2
                elif line.startswith('/*', i):
                    block += 1
                    i += 2
                else:
                    i += 1
                continue
            if line.startswith('//', i):
                break
            if line.startswith('/*', i):
                block += 1
                i += 2
                continue
            m = re.match(r'b?r(#*)"', line[i:])
            if m and (i == 0 or not (line[i - 1].isalnum() or line[i - 1] == '_')):
                raw = len(m.group(1))
                i += m.end()
                continue
            if c == '"':
                i += 1
                while i < n and line[i] != '"':
                    i += 2 if line[i] == '\\' else 1
                i += 1
                buf.append('""')
                continue
            if c == "'":
                m = re.match(r"'(?:\\.[^']*|[^'\\])'", line[i:])
                if m:
                    i += m.end()
                    buf.append("' '")
                    continue
            buf.append(c)
            i += 1
        # A string literal left open at the end of a line is treated as closed there. A multi-line literal with
        # braces inside can then shift a range; every range is printed, so it shows.
        out.append(''.join(buf))
    return out


def body_end(code, start):
    """Last line index (inclusive) of the item whose declaration starts at code[start]."""
    depth = paren = 0
    opened = False
    for i in range(start, len(code)):
        for c in code[i]:
            if c in '([':
                paren += 1
            elif c in ')]':
                paren -= 1
            elif c == '{':
                depth += 1
                opened = True
            elif c == '}':
                depth -= 1
                if opened and depth == 0:
                    return i
            elif c == ';' and not opened and paren <= 0:
                return i
    return len(code) - 1


def lead(lines, start):
    """First line of the doc comments and attributes directly above lines[start]."""
    i = start
    while i > 0 and lines[i - 1].strip().startswith(('///', '#[', '#![')):
        i -= 1
    return i


def find_items(lines, code, name, lo=0, hi=None):
    pat = re.compile(r'^\s*' + QUAL + ITEM + r'\s+' + re.escape(name) + r'\b')
    hi = len(code) if hi is None else hi
    return [(lead(lines, i), body_end(code, i)) for i in range(lo, hi) if pat.match(code[i])]


def find_blocks(code, typ):
    """impl and trait blocks of a type: (first line, last line)."""
    pat = re.compile(r'^\s*(?:unsafe\s+)?(?:impl\b.*\b' + re.escape(typ) + r'\b|' + QUAL + r'trait\s+'
                     + re.escape(typ) + r'\b)')
    return [(i, body_end(code, i)) for i in range(len(code)) if pat.match(code[i])]


def resolve(lines, code, sym):
    sym = sym.strip().strip(TICK)
    m = re.fullmatch(r'L(\d+)-(\d+)', sym)
    if m:
        a, b = int(m.group(1)), int(m.group(2))
        return [(a - 1, min(b, len(lines)) - 1)] if 1 <= a <= b and a <= len(lines) else []
    if sym.startswith('impl '):
        return find_blocks(code, sym[5:].strip())
    if '::' in sym:
        typ, name = sym.rsplit('::', 1)
        typ = typ.rsplit('::', 1)[-1]
        found = []
        for lo, hi in find_blocks(code, typ):
            found += find_items(lines, code, name, lo + 1, hi)
        if not found:
            # a mod's item, or an enum variant / struct field of the type
            pat = re.compile(r'^\s*(?:pub(?:\([^)]*\))?\s+)?' + re.escape(name) + r'\b')
            for lo, hi in find_items(lines, code, typ):
                inner = find_items(lines, code, name, lo + 1, hi)
                found += inner or [(lead(lines, i), i) for i in range(lo + 1, hi) if pat.match(code[i])]
        return found
    return find_items(lines, code, sym)


def outline(lines, code):
    pat = re.compile(r'^\s*(?:unsafe\s+)?(?:impl\b|' + QUAL + ITEM + r'\s+\w)')
    rows, depth = [], 0
    for i, c in enumerate(code):
        if depth <= 1 and pat.match(c):
            rows.append('%6d  %s' % (i + 1, lines[i].rstrip()[:140]))
        depth += c.count('{') - c.count('}')
    return rows


def entries(brief_text):
    out, on = [], False
    for line in brief_text.splitlines():
        s = line.strip()
        if s.startswith(TICK * 3):
            on = (not on) and s[3:].strip().lower() == 'context'
            continue
        if on and s and not s.startswith('#'):
            path, _, syms = s.partition('::')
            out.append((path.strip().strip(TICK), [x for x in (y.strip() for y in syms.split(',')) if x]))
    return out


PATHISH = re.compile(r'^[\w./-]+/[\w./-]+\.\w+$|^[\w-]+\.(?:toml|md|rs|json|yaml|sql|sh|py)$')
NAMEISH = re.compile(r'^(?:impl )?[A-Za-z_]\w*(?:::[A-Za-z_]\w*)*$')


def bullet(text, label):
    """The text of the first '- **<label>**' bullet with its continuation lines."""
    out, on = [], False
    for line in text.splitlines():
        if re.match(r'^\s*[-*]\s+\*\*' + label + r'\*\*', line):
            on = True
        elif on and (re.match(r'^[-*]\s+\*\*', line) or line.startswith('#')):
            break
        if on:
            out.append(line)
    return '\n'.join(out)


def files_bullet(text):
    """Entries derived from the Files bullet: each path with the backticked names up to the next path."""
    out = []
    for tok in re.findall(TICK + r'([^' + TICK + r'\n]+)' + TICK, bullet(text, 'Files')):
        tok = tok.strip()
        if PATHISH.match(tok):
            out.append((tok, []))
        elif out and NAMEISH.match(tok) and tok not in out[-1][1]:
            out[-1][1].append(tok)
    return out


def pack(brief, root, max_symbol, max_total, whole, rows_cap=120):
    text = slurp(brief)
    blocks, missing, deferred, used = [], [], [], 0
    listed = entries(text)
    derived = not listed
    for path, syms in listed or files_bullet(text):
        full = os.path.join(root, path)
        if not os.path.isfile(full):
            if not derived:
                missing.append('%s (no such file)' % path)
            continue
        lines = slurp(full).split('\n')
        if lines and lines[-1] == '':
            lines.pop()
        code = strip_code(lines)
        if derived:
            syms = [s for s in syms if resolve(lines, code, s)]
        if not syms:
            if len(lines) <= whole and used + len(lines) <= max_total:
                blocks.append(('%s (whole file, %d lines)' % (path, len(lines)), lines))
                used += len(lines)
            else:
                rows = outline(lines, code)
                if len(rows) > rows_cap:
                    rows = rows[:rows_cap] + ['        ... %d more items' % (len(rows) - rows_cap)]
                blocks.append(('%s (outline of %d lines: line, signature)' % (path, len(lines)), rows))
                used += len(rows)
            continue
        for sym in syms:
            ranges = resolve(lines, code, sym)
            if not ranges:
                missing.append('%s :: %s' % (path, sym))
                continue
            for a, b in ranges[:4]:
                n = b - a + 1
                tag = '%s :: %s (L%d-%d)' % (path, sym, a + 1, b + 1)
                if n > max_symbol or used + n > max_total:
                    deferred.append('%s, %d lines' % (tag, n))
                else:
                    blocks.append((tag, lines[a:b + 1]))
                    used += n
            if len(ranges) > 4:
                deferred.append('%s :: %s has %d matches; the first 4 are above' % (path, sym, len(ranges)))
    return text, blocks, missing, deferred


def main():
    ap = argparse.ArgumentParser(description=__doc__.replace('FENCE', TICK * 3),
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('briefs', nargs='+')
    ap.add_argument('--check', action='store_true', help='print only what does not resolve; exit 1 if anything')
    ap.add_argument('--root', help='checkout to read source from (default: the git top level of the cwd)')
    ap.add_argument('--max-symbol', type=int, default=220, help='lines; a longer symbol is listed, not printed')
    ap.add_argument('--max-total', type=int, default=1500, help='lines of source printed per brief')
    ap.add_argument('--whole', type=int, default=250, help='a bare path at most this long is printed whole')
    ap.add_argument('--outline', type=int, default=120, help='rows of an outline printed per file')
    a = ap.parse_args()
    root = a.root
    if not root:
        try:
            root = subprocess.run(['git', 'rev-parse', '--show-toplevel'], capture_output=True, text=True,
                                  check=True).stdout.strip()
        except Exception:
            root = os.getcwd()
    bad = 0
    for brief in a.briefs:
        text, blocks, missing, deferred = pack(brief, root, a.max_symbol, a.max_total, a.whole, a.outline)
        if a.check:
            if not entries(text):
                print('%s: no context block (the Files bullet is used instead: %d paths)' % (brief, len(files_bullet(text))))
            for m in missing:
                print('%s: NOT FOUND %s' % (brief, m))
            bad += len(missing)
            continue
        sys.stdout.write(text if text.endswith('\n') else text + '\n')
        if not (blocks or missing or deferred):
            continue
        print('\n---\n\n## Source named by this brief (working tree, as of now)\n')
        print('This is the current code. Do not read these ranges again; after you edit a file, trust the edit and')
        print('the diff, not a fresh read.\n')
        for tag, body in blocks:
            ext = 'rust' if tag.split(' ')[0].endswith('.rs') else ''
            print('### %s\n' % tag)
            print(TICK * 3 + ext)
            print('\n'.join(body))
            print(TICK * 3 + '\n')
        if deferred:
            print('### Not printed (too long or over the budget): read as a window when you need it\n')
            for d in deferred:
                print('- ' + d)
            print()
        if missing:
            print('### NOT FOUND (the brief names it; the tree has moved or the name is wrong)\n')
            for m in missing:
                print('- ' + m)
    return 1 if bad else 0


if __name__ == '__main__':
    sys.exit(main())
