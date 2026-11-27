#!/usr/bin/env python3
"""Move Rust modules between files without retyping them (CLEAN-13).

  python3 -I scripts/split-rs.py outline FILE [--module tests[::nested]]
  python3 -I scripts/split-rs.py outline FILE --impl IMPL
  python3 -I scripts/split-rs.py extract FILE --module NAME [--mod-rs] [--doc TEXT] [--inner-cfg] [--dry-run]
  python3 -I scripts/split-rs.py split FILE --into TOPIC (--span FIRST..LAST)... (--item NAME)... \\
                                 [--doc TEXT] [--append] [--vis] [--dry-run]
  python3 -I scripts/split-rs.py split FILE --into AREA --impl IMPL (--span FIRST..LAST)... (--item NAME)... \\
                                 [--doc TEXT] [--append] [--dry-run]
  python3 -I scripts/split-rs.py delegate FILE --impl IMPL --into AREA (--span FIRST..LAST)... (--item NAME)... \\
                                 [--suffix _impl] [--doc TEXT] [--append] [--dry-run]
  python3 -I scripts/split-rs.py hoist FILE --item NAME... [--dry-run]
  python3 -I scripts/split-rs.py verify [--base REV] [--crate PKG] [--no-cargo] [--allow-use] FILE...
  python3 -I scripts/split-rs.py selfcheck FILE...

A giant file is split in two moves. `extract` turns an inline `mod tests { ... }` into a file of its own
(the body de-indented one level, the declaration left behind as `mod tests;`). `split` then moves runs of
items from that module file into topic modules beside it (`tests/<topic>.rs`), rewriting the `super::` paths
that move one level down. `hoist` undoes a split for the helpers the compiler says two topics need. `verify`
is the proof that nothing but the move happened: it compares the canonical items (rustfmt-formatted, with every
`super::`/`self::` chain resolved to the absolute module it reaches) of the file at a base revision with the
working tree, the module headers, and the static and `cargo test -- --list` test lists. An item is paired with its
module too (its own, or its own with one new module inserted); `use` lines, inner attributes and cfgs may change only
as D4 allows (`--allow-use` admits more `use` lines in the new modules); a name that moved into a new module must not
be left used bare in a file that neither defines nor imports it.

Production code (CLEAN-13 M3): `split --vis` moves visible items too and keeps their reach (a private item
becomes `pub(super)`, `pub(super)` becomes `pub(in crate::<parent>)`, ...), leaves structs, unions and their impls
in the parent, and adds `mod AREA;` plus a `<vis> use AREA::*;` that gives the parent's code and the other children
the bare names back. `split --impl` moves members of an inherent `impl` block into a block of the same header in
the child. `delegate` moves the bodies of a trait impl's members into an inherent block of the child as
`pub(super) fn <name>_impl` and leaves in the trait impl a delegate that returns the body's future unawaited. All
three rewrite `super::` paths one level down and a path-leading `self::` to `super::`. `verify` proves it: impl
members are compared one by one, a moved item must keep its visibility scope, a delegate must be what the
generator makes from its body, and a moved item wider than its parent's private scope needs a glob at least as wide.

Names: an item is named by its identifier (`fn`/type/const/module/macro names), `impl X` or
`impl Trait for X` (`#2` on a repeat), `use <path>`, `<path>!` for a macro call. `L<a>-<b>` names the item
that `outline` prints with that line span. `D1`-`D11` in the messages refer to the CLEAN-13 plan.

Every subcommand that writes refuses, with a `file:line` message and nothing written, when anything is off;
files are written whole, then renamed into place. `--dry-run` prints the writes instead. Exit 0 on success,
1 on a refusal or a failed proof, 2 on a usage error. Python 3, standard library only; offsets are
Python string indexes (characters), the file is read as UTF-8 with line endings kept as they are.
"""

import argparse
import bisect
import collections
import difflib
import os
import re
import subprocess
import sys
import tempfile


class SplitError(Exception):
    """A refusal: `path:line: message`."""

    def __init__(self, msg, path=None, line=None):
        super().__init__(msg)
        self.msg = msg
        self.path = path
        self.line = line

    def __str__(self):
        where = ""
        if self.path:
            where = self.path + (":%d" % self.line if self.line else "")
        elif self.line:
            where = "line %d" % self.line
        return (where + ": " if where else "") + self.msg


# ---------------------------------------------------------------------------------------------------------
# Lexer
# ---------------------------------------------------------------------------------------------------------

Tok = collections.namedtuple("Tok", "kind start end")

_WS = re.compile(r"\s+")
_IDENT = re.compile(r"[^\W\d]\w*")
_NUMBER = re.compile(r"\d\w*")
_FRACTION = re.compile(r"\.\d\w*")
_EXPONENT = re.compile(r"[+-]\d\w*")
_STR_STOP = re.compile(r'["\\]')


def _is_digit(c):
    return "0" <= c <= "9"


def _line_at(text, pos):
    return text.count("\n", 0, pos) + 1


def _string_end(text, i):
    """The index after the closing quote of the string whose opening quote is at i."""
    j = i + 1
    while True:
        m = _STR_STOP.search(text, j)
        if not m:
            raise SplitError("unterminated string literal", None, _line_at(text, i))
        if text[m.start()] == '"':
            return m.start() + 1
        j = m.start() + 2


def _prefixed(text, i):
    """A raw/byte/c string, a byte char or a raw identifier starting at i (an `r`, `b` or `c`), else None."""
    n = len(text)
    c = text[i]
    if c in "bc" and text.startswith("r", i + 1):
        j, raw = i + 2, True
    elif c == "r":
        j, raw = i + 1, True
    else:
        j, raw = i + 1, False
    if raw:
        h = j
        while h < n and text[h] == "#":
            h += 1
        if h < n and text[h] == '"':
            close = '"' + "#" * (h - j)
            e = text.find(close, h + 1)
            if e < 0:
                raise SplitError("unterminated raw string literal", None, _line_at(text, i))
            return "str", e + len(close)
        if c == "r" and h == j + 1 and h < n and (text[h] == "_" or text[h].isalpha()):
            return "ident", _IDENT.match(text, h).end()
        return None
    if j < n and text[j] == '"':
        return "str", _string_end(text, j)
    if c == "b" and j < n and text[j] == "'":
        return _quote(text, j)
    return None


def _quote(text, i):
    """A char literal or a lifetime/label starting at the quote at i."""
    n = len(text)
    if i + 1 >= n:
        return "punct", i + 1
    c1 = text[i + 1]
    if c1 == "\\":
        j = i + 2
        if j >= n:
            raise SplitError("unterminated char literal", None, _line_at(text, i))
        if text[j] == "u" and j + 1 < n and text[j + 1] == "{":
            k = text.find("}", j)
            if k < 0:
                raise SplitError("unterminated char literal", None, _line_at(text, i))
            j = k + 1
        elif text[j] == "x":
            j += 3
        else:
            j += 1
        if j < n and text[j] == "'":
            return "char", j + 1
        raise SplitError("unterminated char literal", None, _line_at(text, i))
    if c1 != "'" and i + 2 < n and text[i + 2] == "'":
        return "char", i + 3
    if c1 == "_" or c1.isalpha():
        return "life", _IDENT.match(text, i + 1).end()
    return "punct", i + 1


def _number_end(text, i):
    n = len(text)
    j = _NUMBER.match(text, i).end()
    hexlike = text.startswith(("0x", "0X"), i)
    if j + 1 < n and text[j] == "." and _is_digit(text[j + 1]):
        j = _FRACTION.match(text, j).end()
    if not hexlike and text[j - 1] in "eE" and j + 1 < n and text[j] in "+-" and _is_digit(text[j + 1]):
        j = _EXPONENT.match(text, j).end()
    return j


def lex(text):
    """Rust source -> tokens (kind, start, end) that re-join to `text` byte for byte.

    Kinds: ws, line (// comment), block (/* */, nested), str (every string form, raw ones included), char,
    life (lifetime or label), ident (raw identifiers included), num, punct (`::` is one token).
    """
    toks = []
    add = toks.append
    n = len(text)
    i = 0
    while i < n:
        c = text[i]
        if c.isspace():
            j = _WS.match(text, i).end()
            add(Tok("ws", i, j))
            i = j
            continue
        if c == "/" and i + 1 < n and text[i + 1] == "/":
            j = text.find("\n", i)
            if j < 0:
                j = n
            elif j > i and text[j - 1] == "\r":
                j -= 1
            add(Tok("line", i, j))
            i = j
            continue
        if c == "/" and i + 1 < n and text[i + 1] == "*":
            depth, j = 1, i + 2
            while depth:
                a = text.find("/*", j)
                b = text.find("*/", j)
                if b < 0:
                    raise SplitError("unterminated block comment", None, _line_at(text, i))
                if 0 <= a < b:
                    depth += 1
                    j = a + 2
                else:
                    depth -= 1
                    j = b + 2
            add(Tok("block", i, j))
            i = j
            continue
        if c == '"':
            j = _string_end(text, i)
            add(Tok("str", i, j))
            i = j
            continue
        if c == "_" or c.isalpha():
            if c in "rbc":
                r = _prefixed(text, i)
                if r:
                    add(Tok(r[0], i, r[1]))
                    i = r[1]
                    continue
            j = _IDENT.match(text, i).end()
            add(Tok("ident", i, j))
            i = j
            continue
        if c == "'":
            kind, j = _quote(text, i)
            add(Tok(kind, i, j))
            i = j
            continue
        if _is_digit(c):
            j = _number_end(text, i)
            add(Tok("num", i, j))
            i = j
            continue
        if c == ":" and text.startswith("::", i):
            add(Tok("punct", i, i + 2))
            i += 2
            continue
        add(Tok("punct", i, i + 1))
        i += 1
    return toks


def comment_doc(text):
    """'outer' for `///`/`/** */`, 'inner' for `//!`/`/*! */`, else None (text of one comment token)."""
    if text.startswith("///") and not text.startswith("////"):
        return "outer"
    if text.startswith("//!"):
        return "inner"
    if text.startswith("/**") and not text.startswith(("/***", "/**/")):
        return "outer"
    if text.startswith("/*!"):
        return "inner"
    return None


# ---------------------------------------------------------------------------------------------------------
# Source: a lexed file with line tables and bracket matching
# ---------------------------------------------------------------------------------------------------------


class Source:
    def __init__(self, text, path="<memory>"):
        self.text = text
        self.path = path
        try:
            self.toks = lex(text)
        except SplitError as e:
            if e.path is None:
                e.path = path
            raise
        starts = [0] + [m.end() for m in re.finditer("\n", text)]
        if len(starts) > 1 and starts[-1] == len(text):
            starts.pop()
        if not text:
            starts = []
        self.starts = starts
        self.nlines = len(starts)
        self.bounds = starts + [len(text)]
        self.eol = "\r\n" if "\r\n" in text else "\n"
        self.sig = [
            i for i, t in enumerate(self.toks) if t.kind not in ("ws", "line", "block")
        ]
        self.pair = {}
        self._match_brackets()
        self._interior = None
        self._tstarts = None
        self._down = None

    def line_of(self, off):
        """1-based line of a character offset."""
        return max(1, min(bisect.bisect_right(self.starts, off), self.nlines))

    def line_slice(self, a, b):
        """The text of lines a..b (1-based, inclusive), line endings included."""
        if a > b:
            return ""
        return self.text[self.bounds[a - 1] : self.bounds[b]]

    def tx(self, i):
        t = self.toks[i]
        return self.text[t.start : t.end]

    def tok_at(self, off):
        """Index of the first token that starts at or after the character offset `off`."""
        if self._tstarts is None:
            self._tstarts = [t.start for t in self.toks]
        return bisect.bisect_left(self._tstarts, off)

    def next_sig(self, i):
        """Index of the first significant token after token index i, or None."""
        p = bisect.bisect_right(self.sig, i)
        return self.sig[p] if p < len(self.sig) else None

    @property
    def interior(self):
        """Lines whose first character lies inside a multi-line string or block comment."""
        if self._interior is None:
            s = set()
            for t in self.toks:
                if t.kind in ("str", "block"):
                    a, b = self.line_of(t.start), self.line_of(t.end - 1)
                    if b > a:
                        s.update(range(a + 1, b + 1))
            self._interior = s
        return self._interior

    def _match_brackets(self):
        stack = []
        text = self.text
        closing = {")": "(", "]": "[", "}": "{"}
        for i, t in enumerate(self.toks):
            if t.kind != "punct" or t.end - t.start != 1:
                continue
            c = text[t.start]
            if c in "([{":
                stack.append((c, i))
            elif c in ")]}":
                if not stack:
                    raise SplitError("unmatched %s" % c, self.path, self.line_of(t.start))
                o, oi = stack.pop()
                if o != closing[c]:
                    raise SplitError(
                        "%s at line %d is closed by %s"
                        % (o, self.line_of(self.toks[oi].start), c),
                        self.path,
                        self.line_of(t.start),
                    )
                self.pair[oi] = i
                self.pair[i] = oi
        if stack:
            o, oi = stack[-1]
            raise SplitError("unclosed %s" % o, self.path, self.line_of(self.toks[oi].start))


def read_source(path):
    try:
        with open(path, encoding="utf-8", newline="") as f:
            text = f.read()
    except (OSError, UnicodeDecodeError) as e:
        raise SplitError("cannot read: %s" % e, path) from None
    return Source(text, path)


# ---------------------------------------------------------------------------------------------------------
# Item parser
# ---------------------------------------------------------------------------------------------------------


def collapse(s):
    return re.sub(r"\s+", " ", s).strip()


class Item:
    """One top-level item of a module body, with the lines that belong to it."""

    def __init__(self, **kw):
        self.kind = ""
        self.name = ""
        self.ident = ""
        self.vis = ""
        self.attrs = []
        self.cfgs = []
        self.is_test = False
        self.first = 0
        self.last = 0
        self.lead_text = ""
        self.head_tok = 0
        self.end_tok = 0
        self.inline = False
        self.open_tok = None
        self.close_tok = None
        self._body = None
        self.__dict__.update(kw)

    def __repr__(self):
        return "Item(%s %r L%d-%d)" % (self.kind, self.name, self.first, self.last)


_ITEM_AFTER_QUALIFIER = {
    "fn", "impl", "trait", "extern", "unsafe", "async", "const", "static", "default", "safe", "auto",
    "struct", "enum", "mod", "type", "use", "union",
}  # fmt: skip
_QUALIFIERS = ("async", "unsafe", "default", "safe", "auto")
_BLOCK_KINDS = ("fn", "struct", "enum", "union", "trait", "impl", "extern_block")


def _is_test_attr(attr):
    path = re.split(r"[(=\s]", attr, maxsplit=1)[0]
    return path == "test" or path.endswith("::test")


def _parse_head(src, i, hi):
    """Parse the item whose first non-attribute token is toks[i]: (info dict, index of its last token)."""
    sig, toks, text = src.sig, src.toks, src.text
    nsig = len(sig)

    def tx(q):
        if q >= nsig or sig[q] >= hi:
            return ""
        t = toks[sig[q]]
        return text[t.start : t.end]

    def kind_of(q):
        return toks[sig[q]].kind if q < nsig and sig[q] < hi else ""

    def after(tok_idx):
        return bisect.bisect_right(sig, tok_idx)

    def fail(msg, q=None):
        t = toks[sig[q]] if q is not None and q < nsig else toks[i]
        raise SplitError(msg, src.path, src.line_of(t.start))

    q = bisect.bisect_left(sig, i)
    start_q = q
    vis = ""
    if tx(q) == "pub":
        vis = "pub"
        q += 1
        if tx(q) == "(" and tx(q + 1) in ("crate", "super", "self", "in"):
            close = src.pair[sig[q]]
            vis = re.sub(
                r"\s*([()])\s*", r"\1", collapse(text[toks[sig[q - 1]].start : toks[close].end])
            )
            q = after(close)

    foreign = False
    while True:
        w, n1 = tx(q), tx(q + 1)
        if w == "const" and n1 in ("fn", "unsafe", "async", "extern"):
            q += 1
        elif w in _QUALIFIERS and n1 in _ITEM_AFTER_QUALIFIER:
            q += 1
        elif w == "extern" and n1 != "crate":
            ext_q = q
            q += 1
            if kind_of(q) == "str":
                q += 1
            if tx(q) == "{":
                foreign = True
                break
            if tx(q) not in ("fn", "unsafe", "async"):
                fail("cannot parse the item (extern ...)", ext_q)
        else:
            break

    w = tx(q)
    info = {"vis": vis}
    name_q = None
    if foreign:
        info["kind"] = "extern_block"
        info["name"] = collapse(text[toks[sig[start_q]].start : toks[sig[q]].start])
        info["name"] = "extern" + info["name"].split("extern", 1)[1].rstrip()
    elif w == "fn":
        info["kind"], name_q = "fn", q + 1
    elif w in ("struct", "enum", "trait"):
        info["kind"], name_q = w, q + 1
    elif w == "union" and kind_of(q + 1) == "ident":
        info["kind"], name_q = "union", q + 1
    elif w == "impl":
        info["kind"] = "impl"
        r = q + 1
        while r < nsig and sig[r] < hi:
            t = toks[sig[r]]
            c = text[t.start : t.end]
            if t.kind == "punct" and c in "([{":
                if c == "{":
                    break
                r = after(src.pair[sig[r]])
                continue
            if t.kind == "ident" and c == "where":
                break
            r += 1
        if r >= nsig or sig[r] >= hi:
            fail("impl has no body", q)
        end_text = toks[sig[r - 1]].end
        info["name"] = collapse(text[toks[sig[q]].start : end_text])
        info["ident"] = info["name"]
    elif w == "type":
        info["kind"], name_q = "type", q + 1
    elif w == "const":
        info["kind"], name_q = "const", q + 1
    elif w == "static":
        info["kind"], name_q = "static", q + 2 if tx(q + 1) == "mut" else q + 1
    elif w == "use":
        info["kind"] = "use"
    elif w == "mod":
        info["kind"], name_q = "mod", q + 1
    elif w == "extern" and tx(q + 1) == "crate":
        info["kind"], name_q = "extern_crate", q + 2
    elif w == "macro_rules" and tx(q + 1) == "!":
        info["kind"], name_q = "macro_rules", q + 2
    else:
        r = q
        parts = []
        if tx(r) == "::":
            r += 1
        while kind_of(r) == "ident":
            parts.append(tx(r))
            r += 1
            if tx(r) == "::":
                r += 1
                continue
            break
        if not parts or tx(r) != "!":
            fail("cannot parse the item at %r" % (w or "end of module"), q)
        info["kind"] = "macro_call"
        info["name"] = "::".join(parts) + "!"
        info["ident"] = info["name"]
        name_q = None
        q = r  # at the `!`

    kind = info["kind"]
    if name_q is not None and "name" not in info:
        nm = tx(name_q)
        if not nm or kind_of(name_q) != "ident":
            fail("%s has no name" % kind, name_q)
        info["name"] = nm
        info["ident"] = nm

    # find the last token
    if kind == "mod":
        after_name = name_q + 1
        if tx(after_name) == ";":
            info["kind"] = "modfile"
            return info, sig[after_name]
        if tx(after_name) != "{":
            fail("mod %s is neither `;` nor `{`" % info["name"], after_name)
        info["inline"] = True
        info["open_tok"] = sig[after_name]
        info["close_tok"] = src.pair[sig[after_name]]
        return info, info["close_tok"]
    if kind in ("macro_rules", "macro_call"):
        r = after_name = (name_q + 1) if kind == "macro_rules" else q + 1
        if kind == "macro_call" and kind_of(r) == "ident" and tx(r + 1) in ("(", "[", "{"):
            r += 1
        d = tx(r)
        if d not in ("(", "[", "{"):
            fail("%s has no body" % kind, r)
        close = src.pair[sig[r]]
        nxt = after(close)
        if d == "{":
            if kind == "macro_call" and tx(nxt) == ";" and src.line_of(
                toks[sig[nxt]].start
            ) == src.line_of(toks[close].end - 1):
                return info, sig[nxt]
            return info, close
        if tx(nxt) != ";":
            fail("%s is not closed by `;`" % kind, nxt)
        return info, sig[nxt]
    if kind == "use":
        info["name"] = collapse(
            text[toks[sig[q]].start : toks[_scan_end(src, q, hi, "semi", fail)].start]
        )
        info["ident"] = info["name"]
    elif kind == "extern_crate":
        pass
    end = _scan_end(src, q, hi, "block" if kind in _BLOCK_KINDS else "semi", fail)
    return info, end


def _scan_end(src, q, hi, style, fail):
    """Token index of the `;` or closing `}` that ends the item whose scan starts at sig position q."""
    sig, toks, text = src.sig, src.toks, src.text
    nsig = len(sig)
    while q < nsig and sig[q] < hi:
        ti = sig[q]
        t = toks[ti]
        if t.kind == "punct" and t.end - t.start == 1:
            c = text[t.start]
            if c in "([{":
                if c == "{" and style == "block":
                    return src.pair[ti]
                q = bisect.bisect_right(sig, src.pair[ti])
                continue
            if c == ";":
                return ti
        q += 1
    fail("item is not terminated by `;` or a block", min(q, nsig - 1))


def parse_items(src, lo, hi):
    """The top-level items of the module body made of tokens [lo, hi), in order.

    Everything between two items belongs to the later one (comments, doc comments, attributes), except a
    comment on the line where the previous item ends. Comments after the last item are a `trailing`
    pseudo-item, runs of `//!` lines an `inner_doc` item, `#![...]` an `inner_attr` item.
    """
    toks, text = src.toks, src.text
    items = []
    lead = None
    lead_last = None
    attrs = []

    def add(info, first_tok, head_tok, end_tok):
        first = src.line_of(toks[first_tok].start)
        last = src.line_of(toks[end_tok].end - 1)
        if items and first <= items[-1].last:
            raise SplitError(
                "%s starts on the line where %s ends" % (info.get("name", info["kind"]), items[-1].name),
                src.path,
                first,
            )
        ls = src.bounds[first - 1]
        lead_text = "\n".join(
            ln.strip() for ln in text[ls : toks[head_tok].start].split("\n") if ln.strip()
        )
        it = Item(
            first=first,
            last=last,
            head_tok=head_tok,
            end_tok=end_tok,
            attrs=list(attrs),
            cfgs=[a for a in attrs if re.match(r"cfg\s*\(", a)],
            is_test=any(_is_test_attr(a) for a in attrs),
            lead_text=lead_text,
            **info,
        )
        if not it.ident:
            it.ident = it.name
        items.append(it)

    i = lo
    while i < hi:
        t = toks[i]
        k = t.kind
        if k == "ws":
            i += 1
            continue
        if k in ("line", "block"):
            if items and lead is None and src.line_of(t.start) == items[-1].last:
                i += 1
                continue
            if comment_doc(text[t.start : t.end]) == "inner":
                end = i
                if k == "line":
                    j = i + 1
                    while (
                        j + 1 < hi
                        and toks[j].kind == "ws"
                        and text.count("\n", toks[j].start, toks[j].end) == 1
                        and toks[j + 1].kind == "line"
                        and comment_doc(text[toks[j + 1].start : toks[j + 1].end]) == "inner"
                    ):
                        end = j + 1
                        j += 2
                add({"kind": "inner_doc", "name": "//!"}, lead if lead is not None else i, i, end)
                lead, lead_last, attrs = None, None, []
                i = end + 1
                continue
            if lead is None:
                lead = i
            lead_last = i
            i += 1
            continue
        if k == "punct" and text[t.start] == "#":
            j = src.next_sig(i)
            if j is not None and j < hi and text[toks[j].start] == "!":
                lb = src.next_sig(j)
                if lb is None or text[toks[lb].start] != "[":
                    raise SplitError("malformed inner attribute", src.path, src.line_of(t.start))
                rb = src.pair[lb]
                add(
                    {"kind": "inner_attr", "name": collapse(text[t.start : toks[rb].end])},
                    lead if lead is not None else i,
                    i,
                    rb,
                )
                lead, lead_last, attrs = None, None, []
                i = rb + 1
                continue
            if j is not None and j < hi and text[toks[j].start] == "[":
                rb = src.pair[j]
                attrs.append(collapse(text[toks[j].end : toks[rb].start]))
                if lead is None:
                    lead = i
                lead_last = rb
                i = rb + 1
                continue
            raise SplitError("malformed attribute", src.path, src.line_of(t.start))
        info, end = _parse_head(src, i, hi)
        add(info, lead if lead is not None else i, i, end)
        lead, lead_last, attrs = None, None, []
        i = end + 1
    if lead is not None:
        if attrs:
            raise SplitError("attribute with no item after it", src.path, src.line_of(toks[lead].start))
        add({"kind": "trailing", "name": "<trailing>"}, lead, lead, lead_last)
    seen = collections.Counter()
    for it in items:
        seen[it.name] += 1
        if seen[it.name] > 1:
            it.name = "%s#%d" % (it.name, seen[it.name])
    return items


def top_items(text, path="<memory>"):
    src = Source(text, path)
    return parse_items(src, 0, len(src.toks))


def body_items(src, it):
    """The items inside an inline module."""
    if it._body is None:
        it._body = parse_items(src, it.open_tok + 1, it.close_tok)
    return it._body


def find_module(src, items, path_parts, what):
    """Descend through inline modules `a::b`: (items of the innermost body, its Item or None)."""
    node = None
    for name in path_parts:
        found = [i for i in items if i.kind == "mod" and i.ident == name]
        if not found:
            raise SplitError("no inline module %r in %s" % (name, what), src.path)
        node = found[0]
        items = body_items(src, node)
    return items, node


def count_tests(src, items):
    """(tests here, tests in nested inline modules at any depth, count of direct nested modules)."""
    here = sum(1 for i in items if i.is_test)
    nested = 0
    mods = 0
    for i in items:
        if i.kind == "mod":
            mods += 1
            h, n, _m = count_tests(src, body_items(src, i))
            nested += h + n
    return here, nested, mods


# ---------------------------------------------------------------------------------------------------------
# Indent and path rewriting
# ---------------------------------------------------------------------------------------------------------


def deindent_lines(src, a, b, n=4):
    """Lines a..b of src, each de-indented by n columns, except lines that start inside a string or block
    comment (their bytes are content). A non-blank line indented less than n is an error."""
    out = []
    interior = src.interior
    for no in range(a, b + 1):
        ln = src.line_slice(no, no)
        if no in interior:
            out.append(ln)
            continue
        body = ln.rstrip("\r\n")
        eol = ln[len(body) :]
        if not body.strip():
            out.append(body[n:] + eol)
        elif body.startswith(" " * n):
            out.append(body[n:] + eol)
        else:
            raise SplitError("line is indented less than %d columns" % n, src.path, no)
    return out


def reindent_text(text, n=4):
    """The inverse of deindent_lines on a whole text (blank lines stay empty)."""
    src = Source(text)
    out = []
    for no in range(1, src.nlines + 1):
        ln = src.line_slice(no, no)
        if no in src.interior or not ln.strip():
            out.append(ln)
        else:
            out.append(" " * n + ln)
    return "".join(out)


def _sig_of(toks):
    return [i for i, t in enumerate(toks) if t.kind not in ("ws", "line", "block")]


def path_chains(text, toks=None):
    """Path-leading `super`/`self` chains: lists of positions (into the significant tokens) of the
    segments of `super::super::X`, plus the significant list. A chain is path-leading when its first
    segment is followed by `::` and not preceded by `::`."""
    toks = toks if toks is not None else lex(text)
    sig = _sig_of(toks)
    n = len(sig)

    def tx(k):
        t = toks[sig[k]]
        return text[t.start : t.end]

    chains = []
    k = 0
    while k < n:
        t = toks[sig[k]]
        if t.kind == "ident" and text[t.start : t.end] in ("super", "self"):
            if k + 1 < n and tx(k + 1) == "::" and (k == 0 or tx(k - 1) != "::"):
                chain = [k]
                m = k
                while m + 2 < n and tx(m + 1) == "::" and tx(m + 2) in ("super", "self"):
                    m += 2
                    chain.append(m)
                chains.append(chain)
                k = m + 1
                continue
        k += 1
    return chains, sig, toks


def _apply(text, edits):
    out = []
    pos = 0
    for a, b, r in sorted(edits):
        out.append(text[pos:a])
        out.append(r)
        pos = b
    out.append(text[pos:])
    return "".join(out)


def down_edits(text, toks=None):
    """D6 and M3-D7, moving one level down: each path-leading `super` gets one more `super::` in front and each
    path-leading `self` becomes `super`. (start, end, replacement) edits."""
    chains, sig, toks = path_chains(text, toks)
    edits = []
    for chain in chains:
        t = toks[sig[chain[0]]]
        if text[t.start : t.end] == "super":
            edits.append((t.start, t.start, "super::"))
        else:
            edits.append((t.start, t.end, "super"))
    return edits


def rewrite_down(text):
    """D6 and M3-D7, moving one level down (see down_edits)."""
    return _apply(text, down_edits(text))


def rewrite_up(text):
    """D6, moving one level up: `super::super::X` -> `super::X`, `super::X` -> `self::X`."""
    chains, sig, toks = path_chains(text)
    edits = []
    for chain in chains:
        first = toks[sig[chain[0]]]
        if text[first.start : first.end] != "super":
            continue
        supers = 0
        for pos in chain:
            t = toks[sig[pos]]
            if text[t.start : t.end] == "super":
                supers += 1
            else:
                break
        if supers >= 2:
            edits.append((first.start, toks[sig[chain[1]]].start, ""))
        else:
            edits.append((first.start, first.end, "self"))
    return _apply(text, edits)


def placeholder_rewrite(text, modpath):
    """Replace each path-leading super/self chain by an identifier naming the absolute module it reaches."""
    chains, sig, toks = path_chains(text)
    edits = []
    for chain in chains:
        cur = list(modpath)
        ups = 0
        for pos in chain:
            t = toks[sig[pos]]
            if text[t.start : t.end] == "super":
                if cur:
                    cur.pop()
                else:
                    ups += 1
        name = "__m_%s%s__" % ("up%d_" % ups if ups else "", "__".join(cur) if cur else "root")
        edits.append((toks[sig[chain[0]]].start, toks[sig[chain[-1]]].end, name))
    return _apply(text, edits)


# ---------------------------------------------------------------------------------------------------------
# Files
# ---------------------------------------------------------------------------------------------------------


def child_dir(path):
    """The directory where the child modules of the module file `path` live."""
    d, b = os.path.split(path)
    if b in ("mod.rs", "lib.rs", "main.rs"):
        return d
    return os.path.join(d, b[:-3] if b.endswith(".rs") else b)


def child_file(path, name, mod_rs=False):
    base = child_dir(path)
    return os.path.join(base, name, "mod.rs") if mod_rs else os.path.join(base, name + ".rs")


def module_name_of(path):
    d, b = os.path.split(os.path.abspath(path))
    if b == "mod.rs":
        return os.path.basename(d)
    return b[:-3] if b.endswith(".rs") else b


def parent_module_file(path):
    """The module file that declares the module file `path` (for hoist), or None."""
    d, b = os.path.split(os.path.abspath(path))
    if b == "mod.rs":
        d = os.path.dirname(d)
    cands = [os.path.join(d, n) for n in ("mod.rs", "lib.rs", "main.rs")] + [d + ".rs"]
    for c in cands:
        if os.path.isfile(c) and os.path.abspath(c) != os.path.abspath(path):
            return c
    return None


class Writes:
    """The files a command wants to write; applied whole, renamed into place, or just printed."""

    def __init__(self):
        self.files = collections.OrderedDict()

    def put(self, path, text, new=False):
        self.files[os.path.abspath(path)] = (text, new)

    def apply(self, dry, out=None):
        out = out or sys.stdout
        for path, (text, new) in self.files.items():
            lines = text.count("\n") + (0 if text.endswith("\n") or not text else 1)
            print(
                "%s %s %s (%d lines)" % ("would write" if dry else "write", "new" if new else "update", path, lines),
                file=out,
            )
        if dry:
            return
        temps = []  # (temp file, target) in the order of `self.files`
        renamed = []  # (target, original bytes or None, mode) of every file already replaced
        made = set()  # directories this call created
        ok = False
        try:
            for path, (text, _new) in self.files.items():
                d = os.path.dirname(path)
                up = d
                while up and not os.path.isdir(up) and os.path.dirname(up) != up:
                    made.add(up)
                    up = os.path.dirname(up)
                os.makedirs(d, exist_ok=True)
                fd, tmp = tempfile.mkstemp(prefix=".split-rs-", suffix=".tmp", dir=d)
                temps.append((tmp, path))
                with os.fdopen(fd, "w", encoding="utf-8", newline="") as f:
                    f.write(text)
                if os.path.exists(path):
                    os.chmod(tmp, os.stat(path).st_mode & 0o7777)
                else:
                    os.chmod(tmp, 0o644)
            for tmp, path in temps:
                try:
                    original = mode = None
                    if os.path.exists(path):
                        with open(path, "rb") as f:
                            original = f.read()
                        mode = os.stat(path).st_mode & 0o7777
                    os.replace(tmp, path)
                except OSError as e:
                    raise SplitError(_rename_failure(path, e, renamed)) from e
                renamed.append((path, original, mode))
            ok = True
        finally:
            for tmp, _ in temps:
                try:
                    os.unlink(tmp)
                except OSError:
                    pass
            if not ok:
                for d in sorted(made, key=len, reverse=True):
                    try:
                        os.rmdir(d)
                    except OSError:
                        pass


def _rename_failure(path, error, renamed):
    """Put back the files already replaced (from the bytes read before), newest first; the refusal's text."""
    lost = []
    for done, original, mode in reversed(renamed):
        try:
            if original is None:
                os.unlink(done)
                continue
            fd, tmp = tempfile.mkstemp(prefix=".split-rs-", suffix=".tmp", dir=os.path.dirname(done))
            try:
                with os.fdopen(fd, "wb") as f:
                    f.write(original)
                os.chmod(tmp, mode)
                os.replace(tmp, done)
            finally:
                try:
                    os.unlink(tmp)
                except OSError:
                    pass
        except OSError:
            lost.append(done)
    msg = "cannot write %s: %s" % (path, error)
    if not renamed:
        return msg + "; no file was changed"
    if lost:
        return "%s; restoring %s failed, so %s differ from the original: check them with git" % (
            msg,
            ", ".join(lost),
            "these" if len(lost) > 1 else "this",
        )
    return "%s; restored the %d file%s already written" % (msg, len(renamed), "" if len(renamed) == 1 else "s")


def item_text(src, it):
    """The item's lines (its leading lines included), ending in a newline."""
    text = src.line_slice(it.first, it.last)
    return text if text.endswith("\n") else text + src.eol


def remove_spans(src, spans, tight=False):
    """The file text without the line spans (sorted, disjoint): blank lines left at a seam collapse to one.
    `tight` leaves none after a line ending in `{` nor before one starting with `}` (members of a block)."""
    segs = []
    prev = 1
    for a, b in spans:
        segs.append((prev, a - 1))
        prev = b + 1
    segs.append((prev, src.nlines))
    out = []
    for k, (a, b) in enumerate(segs):
        chunk = [src.line_slice(no, no) for no in range(a, b + 1)]
        if k > 0:
            while out and not out[-1].strip():
                out.pop()
            while chunk and not chunk[0].strip():
                chunk.pop(0)
            if out and chunk:
                if not (tight and (out[-1].rstrip().endswith("{") or chunk[0].lstrip().startswith("}"))):
                    out.append(src.eol)
        out.extend(chunk)
    text = "".join(out)
    if text and not text.endswith("\n"):
        text += src.eol
    return text


def spans_of(items):
    """Line spans of the items, merged where they touch."""
    spans = []
    for it in sorted(items, key=lambda i: i.first):
        if spans and it.first <= spans[-1][1] + 1:
            spans[-1] = (spans[-1][0], max(spans[-1][1], it.last))
        else:
            spans.append((it.first, it.last))
    return spans


def mod_group_start(items):
    """The first item of the trailing group of `mod x;` declarations, else None."""
    real = [i for i in items if i.kind != "trailing"]
    group = None
    for it in reversed(real):
        if it.kind == "modfile":
            group = it
        else:
            break
    return group


def insert_before_mod_group(text, path, chunk):
    """`chunk` (item texts ending in newlines) placed before the trailing `mod x;` group of `text`."""
    src = Source(text, path)
    items = parse_items(src, 0, len(src.toks))
    eol = src.eol
    group = mod_group_start(items)
    if group is None:
        real = [i for i in items if i.kind != "trailing"]
        end = real[-1].last if real else 0
        head = src.line_slice(1, end)
        tail = src.line_slice(end + 1, src.nlines)
        if head and not head.endswith("\n"):
            head += eol
        return head + (eol if head else "") + chunk + (eol + tail.lstrip("\r\n") if tail.strip() else "")
    head_lines = [src.line_slice(no, no) for no in range(1, group.first)]
    while head_lines and not head_lines[-1].strip():
        head_lines.pop()
    head = "".join(head_lines)
    return head + (eol if head else "") + chunk + eol + src.line_slice(group.first, src.nlines)


def add_mod_line(text, path, topic):
    """`mod topic;` after the last item of the module text, joining a trailing group of `mod x;` lines."""
    src = Source(text, path)
    items = parse_items(src, 0, len(src.toks))
    real = [i for i in items if i.kind != "trailing"]
    if any(i.kind == "modfile" and i.ident == topic for i in real):
        return text
    eol = src.eol
    decl = "mod %s;%s" % (topic, eol)
    if not real:
        return text + (eol if text.strip() else "") + decl
    last = real[-1]
    head = src.line_slice(1, last.last)
    if not head.endswith("\n"):
        head += eol
    tail = src.line_slice(last.last + 1, src.nlines)
    plain = last.kind == "modfile" and last.first == last.last
    return head + ("" if plain else eol) + decl + tail


def resolve_item(items, ref, path):
    m = re.fullmatch(r"L(\d+)-(\d+)", ref)
    if m:
        a, b = int(m.group(1)), int(m.group(2))
        found = [k for k, it in enumerate(items) if (it.first, it.last) == (a, b)]
    else:
        m = re.fullmatch(r"L(\d+)", ref)
        if m:
            found = [k for k, it in enumerate(items) if it.first == int(m.group(1))]
        else:
            found = [k for k, it in enumerate(items) if it.name == ref]
    if not found:
        raise SplitError("no item %r (see `outline`)" % ref, path)
    return found[0]


def movable(it):
    """May the item move into a topic by span? use, macro_rules!, mods and visible items stay (D3)."""
    return it.kind in ("fn", "struct", "enum", "union", "trait", "impl", "type", "const", "static", "macro_call") and not it.vis


def use_bindings(src, it):
    """Names a `use` item binds (the last segment of each branch, or the alias after `as`)."""
    sig = [i for i in src.sig if it.head_tok <= i <= it.end_tok]
    names = set()
    for k, ti in enumerate(sig):
        t = src.toks[ti]
        if t.kind != "ident":
            continue
        word = src.tx(ti)
        prv = src.tx(sig[k - 1]) if k else ""
        nxt = src.tx(sig[k + 1]) if k + 1 < len(sig) else ""
        if prv == "as" or nxt in (",", "}", ";"):
            names.add(word)
    return names


def has_path_head(toks, text, topic):
    """Is there `topic::` (not preceded by `::`) among the code tokens?"""
    sig = _sig_of(toks)
    for k, ti in enumerate(sig):
        t = toks[ti]
        if t.kind == "ident" and text[t.start : t.end] == topic:
            if k + 1 < len(sig) and text[toks[sig[k + 1]].start : toks[sig[k + 1]].end] == "::":
                if k == 0 or text[toks[sig[k - 1]].start : toks[sig[k - 1]].end] != "::":
                    return True
    return False


def module_files(path):
    """FILE itself and every .rs under its module directory."""
    out = [os.path.abspath(path)]
    root = child_dir(os.path.abspath(path))
    if os.path.isdir(root):
        for d, _dirs, files in os.walk(root):
            for f in sorted(files):
                if f.endswith(".rs"):
                    p = os.path.join(d, f)
                    if p not in out:
                        out.append(p)
    return out


def check_topic(src, items, topic, path):
    if not re.fullmatch(r"[a-z_][a-z0-9_]*", topic):
        raise SplitError("topic %r is not a snake_case module name" % topic, path)
    for it in items:
        if it.kind in ("inner_attr", "inner_doc", "trailing", "use", "impl", "macro_call", "extern_block"):
            continue
        if it.ident == topic:
            raise SplitError(
                "topic %r collides with the %s of that name (L%d); a child module would shadow it (D7)"
                % (topic, it.kind, it.first),
                path,
                it.first,
            )
    for it in items:
        if it.kind == "use" and topic in use_bindings(src, it):
            raise SplitError(
                "topic %r collides with a `use` that imports it (L%d, D7)" % (topic, it.first), path, it.first
            )
    for f in module_files(path):
        if os.path.abspath(f) == os.path.abspath(path):
            other = src
        else:
            try:
                other = read_source(f)
            except SplitError:
                continue
        if has_path_head(other.toks, other.text, topic):
            raise SplitError("topic %r collides with the path head `%s::` in %s (D7)" % (topic, topic, f), f)


# ---------------------------------------------------------------------------------------------------------
# outline
# ---------------------------------------------------------------------------------------------------------


def module_items(src, module):
    parts = [p for p in (module or "").split("::") if p]
    items = parse_items(src, 0, len(src.toks))
    if not parts:
        return items, None, src.nlines
    inner, node = find_module(src, items, parts, src.path)
    lines = src.line_of(src.toks[node.close_tok].start) - src.line_of(src.toks[node.open_tok].start) + 1
    return inner, node, lines


def outline_line(src, it):
    kind = "mod;" if it.kind == "modfile" else it.kind
    flags = ""
    if it.kind == "mod":
        h, n, _m = count_tests(src, body_items(src, it))
        flags += " [%d tests]" % (h + n)
    if it.is_test:
        flags += " [test]"
    for c in it.cfgs:
        flags += " [%s]" % c
    if it.vis:
        flags += " [%s]" % it.vis
    name = it.name if it.name.startswith(kind) else "%s %s" % (kind, it.name)
    if len(name) > 110:
        name = name[:109] + "…"
    return "L%d-%d %s%s" % (it.first, it.last, name, flags)


def outline_impl(args):
    src = read_source(args.file)
    items = parse_items(src, 0, len(src.toks))
    blk = items[resolve_impl(items, args.impl, args.file)]
    info = impl_info(src, blk, args.file)
    print("# %s %s (L%d-L%d): %d members" % (args.file, blk.name, blk.first, blk.last, len(info.real)))
    print("# header: %s" % collapse(" ".join(info.attrs + [info.head_core])))
    for m in info.real:
        print(outline_line(src, m))
    return 0


def cmd_outline(args):
    if args.impl:
        return outline_impl(args)
    src = read_source(args.file)
    items, node, lines = module_items(src, args.module)
    here, nested, mods = count_tests(src, items)
    label = args.file + ("::" + args.module if args.module else "")
    print(
        "# %s: %d lines, %d tests (%d at top level, %d in %d nested modules), %d items"
        % (label, lines, here + nested, here, nested, mods, len(items))
    )
    for it in items:
        print(outline_line(src, it))
    return 0


# ---------------------------------------------------------------------------------------------------------
# extract
# ---------------------------------------------------------------------------------------------------------


def check_aligned(src, it):
    """The module's `{` ends its line and its `}` starts its line (what a de-indent can rely on)."""
    toks, text = src.toks, src.text
    o, c = toks[it.open_tok], toks[it.close_tok]
    oline, cline = src.line_of(o.start), src.line_of(c.start)
    nxt = toks[it.open_tok + 1]
    if oline == cline or nxt.kind != "ws" or "\n" not in text[nxt.start : nxt.end]:
        raise SplitError("module %s is not line-aligned (its `{` must end the line)" % it.name, src.path, oline)
    if text[src.bounds[cline - 1] : c.start].strip():
        raise SplitError("module %s is not line-aligned (its `}` must start the line)" % it.name, src.path, cline)


def module_body(src, it):
    """The inline module's body lines de-indented one level, blank lines at both ends dropped."""
    check_aligned(src, it)
    a = src.line_of(src.toks[it.open_tok].start) + 1
    b = src.line_of(src.toks[it.close_tok].start) - 1
    lines = deindent_lines(src, a, b) if a <= b else []
    while lines and not lines[0].strip():
        lines.pop(0)
    while lines and not lines[-1].strip():
        lines.pop()
    return lines


def doc_lines(doc, eol):
    return "".join(("//! " + ln).rstrip() + eol for ln in doc.split("\n"))


def declaration_text(src, it):
    """The file text with the inline module's `{ ... }` replaced by `;`."""
    o, c = src.toks[it.open_tok], src.toks[it.close_tok]
    oline, cline = src.line_of(o.start), src.line_of(c.start)
    head = src.text[src.bounds[oline - 1] : o.start].rstrip() + ";"
    rest = src.text[c.end : src.bounds[cline]]
    return src.line_slice(1, oline - 1) + head + rest + src.line_slice(cline + 1, src.nlines)


def build_extract(src, it, path, mod_rs, doc, inner_cfg):
    """(path of the new file, its text, FILE's new text) for extracting the inline module `it`."""
    if any(re.match(r"path\s*=", a) for a in it.attrs):
        raise SplitError("module %s carries #[path]; extract does not follow it" % it.name, path, it.first)
    body = module_body(src, it)
    target = child_file(path, it.ident, mod_rs)
    if os.path.exists(target):
        raise SplitError("%s already exists" % target, path, it.first)
    eol = src.eol
    out = []
    has_inner_doc = bool(body) and body[0].startswith("//!")
    if doc is None and not has_inner_doc:
        doc = (
            "Tests of `%s`." % module_name_of(path)
            if it.ident == "tests"
            else "The `%s` module of `%s`." % (it.ident, module_name_of(path))
        )
    if doc:
        out.append(doc_lines(doc, eol))
    if inner_cfg:
        if not it.cfgs:
            raise SplitError("--inner-cfg: module %s has no #[cfg] to copy" % it.name, path, it.first)
        for c in it.cfgs:
            out.append("#![%s]%s" % (c, eol))
    text = "".join(out)
    if body:
        text += (eol if text else "") + "".join(body)
    if text and not text.endswith("\n"):
        text += eol
    return target, text, declaration_text(src, it)


def cmd_extract(args):
    src = read_source(args.file)
    items = parse_items(src, 0, len(src.toks))
    found = [i for i in items if i.ident == args.module and i.kind in ("mod", "modfile")]
    if not found:
        raise SplitError("no module %r in the items of %s" % (args.module, args.file), args.file)
    it = found[0]
    if not it.inline:
        raise SplitError("module %s is already a file (`mod %s;`)" % (it.name, it.name), args.file, it.first)
    target, text, new_text = build_extract(src, it, args.file, args.mod_rs, args.doc, args.inner_cfg)
    w = Writes()
    w.put(target, text, new=True)
    w.put(args.file, new_text)
    h, n, _m = count_tests(src, body_items(src, it))
    print("extract: module %s (%d tests) -> %s" % (it.name, h + n, target))
    w.apply(args.dry_run)
    return 0


# ---------------------------------------------------------------------------------------------------------
# split
# ---------------------------------------------------------------------------------------------------------


def movable_prod(src, items, it, path):
    """May the item move by span under --vis (M3-D3)? Structs, unions, the impls of those of this file, `use`,
    `mod`, macros and `extern` stay."""
    if it.kind in ("fn", "enum", "trait", "type", "const", "static"):
        return True
    if it.kind == "impl":
        info = impl_info(src, it, path, strict=False)
        return info.self_name not in {i.ident for i in items if i.kind in ("struct", "union")}
    return False


def cmd_split(args):
    if args.impl:
        return split_impl_members(args)
    return split_items(args)


def split_items(args):
    path = args.file
    prod = args.vis
    src = read_source(path)
    items = parse_items(src, 0, len(src.toks))
    topic = args.into
    explicit = set()
    chosen = set()
    for span in args.span or []:
        parts = span.split("..")
        if len(parts) != 2 or not parts[0] or not parts[1]:
            raise SplitError("--span wants FIRST..LAST, got %r" % span, path)
        a = resolve_item(items, parts[0], path)
        b = resolve_item(items, parts[1], path)
        if a > b:
            raise SplitError("span %s is reversed: %s comes after %s" % (span, parts[0], parts[1]), path, items[a].first)
        chosen.update(range(a, b + 1))
    for ref in args.item or []:
        k = resolve_item(items, ref, path)
        it = items[k]
        if it.kind in ("use", "macro_rules", "mod", "modfile", "inner_attr", "inner_doc", "trailing", "extern_crate"):
            raise SplitError("%s %s cannot move (D3: it stays in the parent)" % (it.kind, it.name), path, it.first)
        if prod and it.kind in ("struct", "union", "macro_call", "extern_block"):
            raise SplitError(
                "%s %s cannot move under --vis (M3-D3: it stays in the parent)" % (it.kind, it.name), path, it.first
            )
        explicit.add(k)
        chosen.add(k)
    if not chosen:
        raise SplitError("nothing selected: give --span and/or --item", path)
    moved, kept = [], []
    for k in sorted(chosen):
        it = items[k]
        if k in explicit or (movable_prod(src, items, it, path) if prod else movable(it)):
            moved.append(it)
        else:
            kept.append(it)
    if not moved:
        raise SplitError("nothing to move: every selected item stays (%s)" % ", ".join(i.name for i in kept), path)
    existing = [p for p in (child_file(path, topic), child_file(path, topic, True)) if os.path.exists(p)]
    if existing and not args.append:
        raise SplitError("%s already exists (use --append to add to it)" % existing[0], path)
    if not existing:
        check_topic(src, items, topic, path)
    target = existing[0] if existing else child_file(path, topic)
    eol = src.eol
    texts = []
    base_path = module_path_for(path) if prod else None
    for it in moved:
        if prod:
            texts.append(moved_text(src, it.first, it.last, vis_items_of(src, it, path), base_path))
        else:
            texts.append(rewrite_down(item_text(src, it)))
    glob_line = None
    if prod:
        free = [it for it in moved if it.kind in _VIS_KINDS]
        if free:
            v = widest_vis([it.vis for it in free], base_path, path)
            glob_line = ("%s use %s::*;" % (v, topic)) if v else "use %s::*;" % topic
    chunk = eol.join(texts)
    if existing:
        old = read_source(target).text
        if old and not old.endswith("\n"):
            old += eol
        new_topic = old + eol + chunk
    else:
        doc = args.doc or "The `%s` topic of `%s`." % (topic, module_name_of(path))
        new_topic = doc_lines(doc, eol) + eol + "use super::*;" + eol + eol + chunk
    removed = remove_spans(src, spans_of(moved))
    new_parent = add_mod_decl(removed, path, topic, glob_line) if prod else add_mod_line(removed, path, topic)
    w = Writes()
    w.put(target, new_topic, new=not existing)
    w.put(path, new_parent)
    tests = sum(1 for i in moved if i.is_test)
    print("split: %d items (%d tests) -> %s" % (len(moved), tests, target))
    for it in moved:
        print("  moved %s %s%s" % (it.kind, it.name, " [test]" if it.is_test else ""))
    if kept:
        if prod:
            print("  kept in %s (use, mod, macros, structs, unions and their impls stay, M3-D3):" % path)
        else:
            print("  kept in %s (use, macro_rules!, mod and visible items stay, D3):" % path)
        for it in kept:
            print("    %s %s" % (it.kind, it.name))
    w.apply(args.dry_run)
    return 0


# ---------------------------------------------------------------------------------------------------------
# hoist
# ---------------------------------------------------------------------------------------------------------


def cmd_hoist(args):
    path = args.file
    src = read_source(path)
    items = parse_items(src, 0, len(src.toks))
    parent = parent_module_file(path)
    if parent is None:
        raise SplitError("no parent module file found for %s (mod.rs, lib.rs, main.rs or <dir>.rs)" % path, path)
    chosen = []
    for ref in args.item:
        k = resolve_item(items, ref, path)
        it = items[k]
        if it.kind in ("use", "macro_rules", "mod", "modfile", "inner_attr", "inner_doc", "trailing", "extern_crate"):
            raise SplitError("%s %s cannot be hoisted" % (it.kind, it.name), path, it.first)
        chosen.append(k)
    moved = [items[k] for k in sorted(set(chosen))]
    psrc = read_source(parent)
    chunk = psrc.eol.join(rewrite_up(item_text(src, it)) for it in moved)
    new_parent = insert_before_mod_group(psrc.text, parent, chunk)
    new_child = remove_spans(src, spans_of(moved))
    w = Writes()
    w.put(parent, new_parent)
    w.put(path, new_child)
    print("hoist: %d items from %s into %s" % (len(moved), path, parent))
    for it in moved:
        print("  moved %s %s" % (it.kind, it.name))
    if not any(i.kind == "modfile" and i.ident == module_name_of(path) for i in parse_items(psrc, 0, len(psrc.toks))):
        print("  note: %s does not declare `mod %s;`" % (parent, module_name_of(path)))
    w.apply(args.dry_run)
    return 0


# ---------------------------------------------------------------------------------------------------------
# Visibility, scopes and impl blocks (CLEAN-13 M3)
# ---------------------------------------------------------------------------------------------------------

_VIS_KINDS = ("fn", "struct", "enum", "union", "trait", "type", "const", "static")
_NO_MOVE_ITEM = ("use", "macro_rules", "mod", "modfile", "inner_attr", "inner_doc", "trailing", "extern_crate")


def vis_down(vis, base_path):
    """M3-D2: the visibility that keeps an item's reach when it moves one module down, into a child of its
    module. `base_path` is the module path (from the crate root) of the module it leaves, or None."""
    if vis in ("", "pub(self)"):
        return "pub(super)"
    if vis == "pub(super)":
        if base_path is None:
            return "pub(in super::super)"
        if not base_path:
            raise SplitError("`pub(super)` in the crate root has no module to name")
        parent = base_path[:-1]
        return "pub(in crate::%s)" % "::".join(parent) if parent else "pub(crate)"
    m = re.fullmatch(r"pub\(in (self|super)\)", vis)
    if m:
        return "pub(in super)" if m.group(1) == "self" else "pub(in super::super)"
    if re.match(r"pub\(in (?:self|super)::", vis):
        return rewrite_down(vis)
    return vis


def scope_of(vis, mp, base):
    """The reach of `vis` declared in the module `mp` (a path below the file's module): ("pub",); ("abs", parts)
    when `base`, the file's module path from the crate root, is known; ("rel", ups, parts) from the file's module
    when it is not; ("crate",) and ("cpath", parts) for `crate` paths then."""
    if vis == "pub":
        return ("pub",)
    if vis == "pub(crate)":
        return ("abs", ()) if base is not None else ("crate",)
    if vis in ("", "pub(self)"):
        segs = ["self"]
    elif vis == "pub(super)":
        segs = ["super"]
    else:
        m = re.fullmatch(r"pub\(in ([^)]*)\)", vis)
        if not m:
            return ("odd", vis)
        segs = [s.strip() for s in m.group(1).split("::")]
    if segs[0] == "crate":
        rest = tuple(segs[1:])
        if base is not None:
            return ("abs", rest)
        return ("cpath", rest) if rest else ("crate",)
    parts, ups = list(mp), 0
    for seg in segs:
        if seg == "self":
            continue
        if seg == "super":
            if parts:
                parts.pop()
            else:
                ups += 1
        else:
            parts.append(seg)
    if base is not None:
        if ups > len(base):
            return ("odd", vis)
        return ("abs", tuple(base[: len(base) - ups]) + tuple(parts))
    return ("rel", ups, tuple(parts))


def _anchor(scope, top):
    return tuple("^%d" % k for k in range(top - 1, scope[1] - 1, -1)) + scope[2]


def scope_covers(a, b):
    """Is the scope `a` as wide as `b` (every module that sees `b` sees through `a`)?"""
    if a == b or a == ("pub",):
        return True
    if b == ("pub",):
        return False
    if a[0] == "abs" and b[0] == "abs":
        return b[1][: len(a[1])] == a[1]
    if a[0] == "rel" and b[0] == "rel":
        top = max(a[1], b[1])
        wide = _anchor(a, top)
        return _anchor(b, top)[: len(wide)] == wide
    if a == ("crate",):
        return b[0] in ("rel", "cpath", "crate")
    return False


def widest_vis(vises, base_path, path):
    """The one of `vises` (as seen from the module they were written in) whose scope covers all the others."""
    best = None
    for v in vises:
        v = "" if v == "pub(self)" else v
        s = scope_of(v, (), base_path)
        if best is None or scope_covers(s, best[1]):
            best = (v, s)
        elif not scope_covers(best[1], s):
            raise SplitError(
                "the moved items' visibilities `%s` and `%s` have no widest one; move them in two commands"
                % (best[0] or "private", v or "private"),
                path,
            )
    return best[0] if best else ""


def module_path_for(path):
    """The module path of the module file `path` from its crate root, or None without a `src/` directory."""
    p = os.path.abspath(path)
    d = os.path.dirname(p)
    while True:
        if os.path.isfile(os.path.join(d, "Cargo.toml")):
            return module_path_of(os.path.relpath(p, d).replace(os.sep, "/"))
        parent = os.path.dirname(d)
        if parent == d:
            break
        d = parent
    return module_path_of(p.replace(os.sep, "/"))


def crate_src_dir(path):
    """The `src` directory of the crate that holds `path` (its own directory when there is none)."""
    d = os.path.dirname(os.path.abspath(path))
    cur = d
    while True:
        if os.path.isfile(os.path.join(cur, "Cargo.toml")):
            s = os.path.join(cur, "src")
            return s if os.path.isdir(s) else cur
        parent = os.path.dirname(cur)
        if parent == cur:
            break
        cur = parent
    cur = d
    while True:
        if os.path.basename(cur) == "src":
            return cur
        parent = os.path.dirname(cur)
        if parent == cur:
            return d
        cur = parent


def find_defined_fns(root_dir, names):
    """name -> (file, line) of the first `fn name` text found under `root_dir` for each of `names`."""
    found = {}
    if not names:
        return found
    pat = re.compile(r"\bfn\s+(%s)\b" % "|".join(re.escape(n) for n in names))
    for d, _dirs, files in os.walk(root_dir):
        for f in sorted(files):
            if not f.endswith(".rs"):
                continue
            p = os.path.join(d, f)
            try:
                with open(p, encoding="utf-8", newline="") as fh:
                    text = fh.read()
            except (OSError, UnicodeDecodeError):
                continue
            for m in pat.finditer(text):
                found.setdefault(m.group(1), (p, text.count("\n", 0, m.start()) + 1))
    return found


def norm_tokens(text):
    """The significant tokens of `text` as one string: formatting, comments and trailing commas do not count."""
    toks = lex(text)
    sig = [t for t in toks if t.kind not in ("ws", "line", "block")]
    out = []
    for k, t in enumerate(sig):
        w = text[t.start : t.end]
        if w == ",":
            if k + 1 == len(sig) or text[sig[k + 1].start : sig[k + 1].end] in (")", "]", "}", "{"):
                continue
        out.append(w)
    return " ".join(out)


def vis_span(src, it):
    """The character span of the item's visibility tokens; an empty one before its first keyword without any."""
    t0 = src.toks[it.head_tok]
    if not it.vis:
        return t0.start, t0.start
    if it.vis == "pub":
        return t0.start, t0.end
    q = bisect.bisect_left(src.sig, it.head_tok)
    return t0.start, src.toks[src.pair[src.sig[q + 1]]].end


def src_down_edits(src):
    """The M3-D7 path edits of the whole file, sorted, with their start offsets."""
    if getattr(src, "_down", None) is None:
        src._down = sorted(down_edits(src.text, src.toks))
        src._down_starts = [e[0] for e in src._down]
    return src._down, src._down_starts


def moved_text(src, first, last, vis_items, base_path, extra=()):
    """Lines first..last of src as they read one module down: paths by M3-D7, the visibility of each of
    `vis_items` (items inside the lines) by M3-D2, plus `extra` (start, end, text) edits in file offsets."""
    a, b = src.bounds[first - 1], src.bounds[last]
    edits, starts = src_down_edits(src)
    sel = list(edits[bisect.bisect_left(starts, a) : bisect.bisect_left(starts, b)])
    for it in vis_items:
        if it.kind not in _VIS_KINDS:
            continue
        new = vis_down(it.vis, base_path)
        if new == rewrite_down(it.vis):
            continue
        s, e = vis_span(src, it)
        if e > s:
            sel = [x for x in sel if not (s <= x[0] < e)]
            sel.append((s, e, new))
        else:
            sel.append((s, s, new + " "))
    sel.extend(extra)
    text = _apply(src.text[a:b], [(s - a, e - a, r) for s, e, r in sel])
    return text if text.endswith("\n") else text + src.eol


class ImplInfo:
    """The parts of an `impl` item: header bytes, attributes, members."""

    pass


def _is_arrow(src, k):
    """Is the `>` at significant position k the tail of `->` or `=>`?"""
    if k == 0:
        return False
    prev, cur = src.sig[k - 1], src.sig[k]
    return src.tx(prev) in ("-", "=") and src.toks[prev].end == src.toks[cur].start


def impl_info(src, it, path=None, strict=True):
    """Parse the `impl` item `it`: its qualifiers, header, attributes and members (an Item each, via
    parse_items). `info.aligned` says whether the block can be cut by lines (its `{` ends a line and its `}`
    starts one, or it is empty); a block that cannot is refused when `strict`. A member that does not parse is
    `info.error` (raised when `strict`)."""
    path = path or src.path
    sig, toks, text = src.sig, src.toks, src.text
    nsig = len(sig)
    q = bisect.bisect_left(sig, it.head_tok)
    quals = []
    while src.tx(sig[q]) != "impl":
        quals.append(src.tx(sig[q]))
        q += 1
    impl_q = q
    generic = src.tx(sig[impl_q + 1]) == "<"
    r = impl_q + 1
    depth, for_q, gen_end_q, where_seen = 0, None, None, False
    while r < nsig:
        ti = sig[r]
        w = src.tx(ti)
        if toks[ti].kind == "punct" and w in ("(", "["):
            r = bisect.bisect_right(sig, src.pair[ti])
            continue
        if w == "{":
            break
        if w == "<":
            depth += 1
        elif w == ">" and not _is_arrow(src, r):
            depth -= 1
            if depth == 0 and generic and gen_end_q is None:
                gen_end_q = r
        elif w == "where" and toks[ti].kind == "ident":
            where_seen = True
        elif w == "for" and toks[ti].kind == "ident" and depth == 0 and not where_seen and for_q is None:
            for_q = r
        r += 1
    open_tok = sig[r]
    close_tok = src.pair[open_tok]
    info = ImplInfo()
    info.it, info.open_tok, info.close_tok = it, open_tok, close_tok
    info.quals, info.generic, info.trait = quals, generic, for_q is not None
    head_start = toks[it.head_tok].start
    info.head_core = text[head_start : toks[open_tok].start].rstrip()
    info.header = text[head_start : toks[open_tok].end]
    if for_q is not None:
        tail = toks[sig[for_q + 1]].start
        info.derived = "impl " + text[tail : toks[open_tok].end]
        info.derived_core = "impl " + text[tail : toks[open_tok].start].rstrip()
        self_q = for_q + 1
    else:
        info.derived = info.derived_core = None
        self_q = gen_end_q + 1 if gen_end_q is not None else impl_q + 1
    # the name of the type the impl is for: the last segment of its path
    name, k = None, self_q
    while k < nsig and sig[k] < open_tok:
        w = src.tx(sig[k])
        if w in ("&", "mut", "dyn") or toks[sig[k]].kind == "life":
            k += 1
        elif toks[sig[k]].kind == "ident" and w != "where":
            name = w
            if k + 1 < nsig and src.tx(sig[k + 1]) == "::":
                k += 2
                continue
            break
        else:
            name = None
            break
    info.self_name = name
    # attributes and docs on the lines before the head
    attrs, docs = [], False
    k = src.tok_at(src.bounds[it.first - 1])
    while k < it.head_tok:
        t = toks[k]
        if t.kind in ("line", "block"):
            if comment_doc(text[t.start : t.end]) == "outer":
                docs = True
        elif t.kind == "punct" and text[t.start] == "#":
            lb = src.next_sig(k)
            rb = src.pair[lb]
            if re.match(r"\s*doc\b", text[toks[lb].end : toks[rb].start]):
                docs = True
            else:
                attrs.append(text[t.start : toks[rb].end])
            k = rb
        k += 1
    info.attrs, info.docs = attrs, docs
    info.key = (tuple(squash(a) for a in attrs), norm_tokens(info.head_core))
    info.dkey = (info.key[0], norm_tokens(info.derived_core)) if info.derived_core else None
    info.error, info.problem, info.aligned = None, None, False
    info.members, info.real = [], []
    info.open_line, info.close_line = src.line_of(toks[open_tok].start), src.line_of(toks[close_tok].start)
    try:
        members = parse_items(src, open_tok + 1, close_tok)
        for m in members:
            if m.kind in ("inner_attr", "inner_doc"):
                raise SplitError(
                    "%s: inner attributes and docs inside an impl are not supported" % it.name, path, m.first
                )
    except SplitError as e:
        info.error = e
        if strict:
            raise
        return info
    info.members = members
    info.real = [m for m in members if m.kind != "trailing"]
    oline, cline = info.open_line, info.close_line
    empty = not members and not text[toks[open_tok].end : toks[close_tok].start].strip()
    nxt = toks[open_tok + 1]
    opens = oline < cline and nxt.kind == "ws" and "\n" in text[nxt.start : nxt.end]
    closes = not text[src.bounds[cline - 1] : toks[close_tok].start].strip()
    info.aligned = empty or (opens and closes)
    if not info.aligned:
        info.problem = SplitError(
            "%s is not line-aligned (its `{` must end a line and its `}` start one)" % it.name,
            path,
            oline if not opens else cline,
        )
        if strict:
            raise info.problem
    return info


def resolve_impl(items, ref, path):
    k = resolve_item(items, ref, path)
    it = items[k]
    if it.kind != "impl":
        raise SplitError("%s is not an impl block (it is a %s)" % (it.name, it.kind), path, it.first)
    return k


def select_members(info, args, path):
    """Indexes into info.real chosen by --span and --item."""
    real = info.real
    chosen = set()
    for span in args.span or []:
        parts = span.split("..")
        if len(parts) != 2 or not parts[0] or not parts[1]:
            raise SplitError("--span wants FIRST..LAST, got %r" % span, path)
        a, b = resolve_item(real, parts[0], path), resolve_item(real, parts[1], path)
        if a > b:
            raise SplitError("span %s is reversed: %s comes after %s" % (span, parts[0], parts[1]), path, real[a].first)
        chosen.update(range(a, b + 1))
    for ref in args.item or []:
        chosen.add(resolve_item(real, ref, path))
    if not chosen:
        raise SplitError("nothing selected: give --span and/or --item", path)
    return sorted(chosen)


def vis_items_of(src, it, path):
    """The items inside `it` whose visibility M3-D2 rewrites when it moves: itself, or an inherent impl's members."""
    if it.kind == "impl":
        info = impl_info(src, it, path, strict=False)
        if info.trait:
            return []
        if info.error or not info.aligned:
            raise info.error or info.problem
        return info.real
    return [it] if it.kind in _VIS_KINDS else []


def replace_spans(src, repl):
    """The file text with the line spans (first, last, text) replaced."""
    out, prev = [], 1
    for a, b, text in sorted(repl):
        out.append(src.line_slice(prev, a - 1))
        out.append(text.replace("\n", src.eol) if src.eol != "\n" else text)
        prev = b + 1
    out.append(src.line_slice(prev, src.nlines))
    return "".join(out)


def add_mod_decl(text, path, topic, glob_line=None):
    """M3-D4: `mod topic;` after the last `mod x;` without a `test` cfg (`cfg_has_test`: `cfg(test)`,
    `cfg(all(test, ..))`), else before the trailing group of `mod x;` lines, else at the end; `glob_line` (a
    `use topic::*;` line) follows it."""
    src = Source(text, path)
    items = parse_items(src, 0, len(src.toks))
    real = [i for i in items if i.kind != "trailing"]
    eol = src.eol
    mods = [i for i in real if i.kind == "modfile"]
    have_mod = any(i.ident == topic for i in mods)
    glob_re = re.compile(r"use (?:self::)?%s::\*" % re.escape(topic))
    have_glob = any(i.kind == "use" and glob_re.fullmatch(i.name) for i in real)
    chunk = "" if have_mod else "mod %s;%s" % (topic, eol)
    if glob_line and not have_glob:
        chunk += glob_line + eol
    if glob_line and have_glob:
        text = widen_glob(src, real, glob_re, glob_line, path)
        if not chunk:
            return text
        return add_mod_decl(text, path, topic)
    if not chunk:
        return text
    nontest = [i for i in mods if not any(cfg_has_test(c) for c in i.cfgs)]
    if nontest:
        last = nontest[-1]
        head = src.line_slice(1, last.last)
        if not head.endswith("\n"):
            head += eol
        return head + chunk + src.line_slice(last.last + 1, src.nlines)
    return insert_before_mod_group(text, path, chunk)


def widen_glob(src, items, glob_re, glob_line, path):
    """M3-D4 under --append: an existing `use topic::*;` narrower than `glob_line` takes `glob_line`'s visibility."""
    m = _GLOB_USE.match(glob_line)
    new_vis = re.sub(r"\s+", " ", m.group(1) or "").strip()
    base_path = module_path_for(path)
    for it in items:
        if it.kind != "use" or not glob_re.fullmatch(it.name):
            continue
        for n in range(it.first, it.last + 1):
            line = src.line_slice(n, n)
            lm = _GLOB_USE.match(line.strip())
            if not lm:
                continue
            old_vis = re.sub(r"\s+", " ", lm.group(1) or "").strip()
            if widest_vis([old_vis, new_vis], base_path, path) == old_vis:
                return src.text
            indent = line[: len(line) - len(line.lstrip())]
            ending = line[len(line.rstrip("\r\n")) :]
            return src.line_slice(1, n - 1) + indent + glob_line + ending + src.line_slice(n + 1, src.nlines)
    return src.text


def merge_into_child(child, key, texts, eol):
    """The child file text with `texts` (member texts ending in newlines) added to its first impl block with
    the header `key`; None when it has none."""
    items = parse_items(child, 0, len(child.toks))
    for it in items:
        if it.kind != "impl":
            continue
        ci = impl_info(child, it, strict=False)
        if ci.error or not ci.aligned or ci.key != key:
            continue
        before = child.line_slice(1, ci.close_line - 1)
        if not before.endswith("\n"):
            before += eol
        return before + (eol if ci.real else "") + eol.join(texts) + child.line_slice(ci.close_line, child.nlines)
    return None


def block_head(info, eol, derived=False):
    """The header of a new block built from `info`'s non-doc attributes and header bytes (through the `{`)."""
    return "".join(a + eol for a in info.attrs) + (info.derived if derived else info.header) + eol


def check_child_target(path, topic, args, src, items):
    existing = [p for p in (child_file(path, topic), child_file(path, topic, True)) if os.path.exists(p)]
    if existing and not args.append:
        raise SplitError("%s already exists (use --append to add to it)" % existing[0], path)
    if not existing:
        check_topic(src, items, topic, path)
    return existing[0] if existing else child_file(path, topic)


def write_child(path, topic, args, existing_target, key, texts, whole_block, eol):
    """The text of the child file with members `texts` (a block `whole_block` when none matches `key`)."""
    if existing_target:
        child = read_source(existing_target)
        merged = merge_into_child(child, key, texts, eol) if key is not None else None
        if merged is not None:
            return merged
        old = child.text
        if old and not old.endswith("\n"):
            old += eol
        return old + eol + whole_block
    doc = args.doc or "The `%s` topic of `%s`." % (topic, module_name_of(path))
    return doc_lines(doc, eol) + eol + "use super::*;" + eol + eol + whole_block


def split_impl_members(args):
    """`split --impl`: members of an inherent impl block move into a new block of the child (M3-D5)."""
    path = args.file
    src = read_source(path)
    items = parse_items(src, 0, len(src.toks))
    topic = args.into
    blk = items[resolve_impl(items, args.impl, path)]
    info = impl_info(src, blk, path)
    if info.trait:
        raise SplitError(
            "%s is a trait impl: use `delegate` to move its members, or move the whole impl with `split --vis --item`"
            % blk.name,
            path,
            blk.first,
        )
    chosen = select_members(info, args, path)
    members = [info.real[i] for i in chosen]
    whole = len(chosen) == len(info.real)
    base_path = module_path_for(path)
    eol = src.eol
    existing = os.path.exists(child_file(path, topic)) or os.path.exists(child_file(path, topic, True))
    target = check_child_target(path, topic, args, src, items)
    texts = [moved_text(src, m.first, m.last, [m], base_path) for m in members]
    if whole:
        whole_block = moved_text(src, blk.first, blk.last, info.real, base_path)
        if existing and info.docs and merge_into_child(read_source(target), info.key, [""], eol) is not None:
            raise SplitError(
                "%s carries docs and the child holds a block with its header: it cannot be merged" % blk.name, path, blk.first
            )
        key = None if info.docs else info.key
        removed = [blk]
    else:
        whole_block = block_head(info, eol) + eol.join(texts) + "}" + eol
        key = info.key
        removed = members
    new_child = write_child(path, topic, args, target if existing else None, key, texts, whole_block, eol)
    new_parent = add_mod_decl(remove_spans(src, spans_of(removed), tight=True), path, topic)
    w = Writes()
    w.put(target, new_child, new=not existing)
    w.put(path, new_parent)
    print("split: %d members of %s -> %s%s" % (len(members), blk.name, target, " (the whole block)" if whole else ""))
    for m in members:
        print("  moved %s %s" % (m.kind, m.name))
    w.apply(args.dry_run)
    return 0


# ---------------------------------------------------------------------------------------------------------
# delegate
# ---------------------------------------------------------------------------------------------------------


class Param:
    __slots__ = ("recv", "name", "decl")


class Sig:
    __slots__ = ("name", "name_tok", "is_async", "generics", "params", "ret", "where")


def _angle_end(src, q, fail):
    """Significant position of the `>` that closes the `<` at position q."""
    sig, depth, k = src.sig, 0, q
    while k < len(sig):
        ti = sig[k]
        w = src.tx(ti)
        if w in ("(", "[", "{") and src.toks[ti].kind == "punct":
            k = bisect.bisect_right(sig, src.pair[ti])
            continue
        if w == "<":
            depth += 1
        elif w == ">" and not _is_arrow(src, k):
            depth -= 1
            if depth == 0:
                return k
        k += 1
    fail("unclosed `<`", q)


def _split_params(src, lp, rp):
    sig = src.sig
    k, k1 = bisect.bisect_right(sig, lp), bisect.bisect_left(sig, rp)
    groups, cur, depth = [], [], 0
    while k < k1:
        ti = sig[k]
        w = src.tx(ti)
        if w in ("(", "[", "{") and src.toks[ti].kind == "punct":
            e = bisect.bisect_right(sig, src.pair[ti])
            cur.extend(sig[k:e])
            k = e
            continue
        if w == "<":
            depth += 1
        elif w == ">" and not _is_arrow(src, k):
            depth = max(0, depth - 1)
        elif w == "," and depth == 0:
            groups.append(cur)
            cur = []
            k += 1
            continue
        cur.append(ti)
        k += 1
    if cur:
        groups.append(cur)
    return groups


def parse_sig(src, it, path):
    """A member fn's signature from its tokens (M3-D6): qualifiers, name, generics, the parameters split at
    depth-0 commas, the return type and the where clause."""
    sig, toks, text = src.sig, src.toks, src.text
    nsig = len(sig)

    def tx(k):
        return src.tx(sig[k]) if 0 <= k < nsig else ""

    def fail(msg, k=None):
        t = toks[sig[k]] if k is not None and k < nsig else toks[it.head_tok]
        raise SplitError(msg, path, src.line_of(t.start))

    q = bisect.bisect_left(sig, it.head_tok)
    if tx(q) == "pub":
        q += 1
        if tx(q) == "(":
            q = bisect.bisect_right(sig, src.pair[sig[q]])
    is_async = False
    while tx(q) in ("async", "unsafe", "const", "extern", "default", "safe"):
        w = tx(q)
        if w != "async":
            fail("member %s is a `%s` fn: it cannot be delegated" % (it.name, w), q)
        is_async = True
        q += 1
    if tx(q) != "fn":
        fail("member %s is not a fn" % it.name, q)
    name_q = q + 1
    if toks[sig[name_q]].kind != "ident":
        fail("member %s has no name" % it.name, name_q)
    s = Sig()
    s.name, s.name_tok, s.is_async = tx(name_q), sig[name_q], is_async
    q = name_q + 1
    s.generics = ""
    if tx(q) == "<":
        j = _angle_end(src, q, fail)
        s.generics = collapse(text[toks[sig[q]].start : toks[sig[j]].end])
        q = j + 1
    if tx(q) != "(":
        fail("member %s has no parameter list" % it.name, q)
    lp = sig[q]
    rp = src.pair[lp]
    s.params = []
    for n, g in enumerate(_split_params(src, lp, rp), start=1):
        texts = [src.tx(ti) for ti in g]
        p = Param()
        k = 0
        if texts[0] == "&":
            k = 1
            if k < len(texts) and toks[g[k]].kind == "life":
                k += 1
            if k < len(texts) and texts[k] == "mut":
                k += 1
        elif texts[0] == "mut":
            k = 1
        if k < len(texts) and texts[k] == "self" and (k + 1 == len(texts) or texts[k + 1] == ":"):
            first = g[1] if texts[0] == "mut" else g[0]
            p.recv, p.name = True, None
            p.decl = collapse(text[toks[first].start : toks[g[-1]].end])
        else:
            k = 1 if texts[0] == "mut" else 0
            ok = (
                len(texts) > k + 2
                and toks[g[k]].kind == "ident"
                and texts[k] not in ("_", "ref", "self")
                and texts[k + 1] == ":"
            )
            if not ok:
                fail("parameter %d of %s is a pattern (a delegate forwards plain `name: Type` parameters)" % (n, it.name), q)
            p.recv, p.name = False, texts[k]
            p.decl = "%s: %s" % (p.name, collapse(text[toks[g[k + 2]].start : toks[g[-1]].end]))
        s.params.append(p)
    q = bisect.bisect_right(sig, rp)
    s.ret = s.where = None
    if tx(q) == "-" and tx(q + 1) == ">" and toks[sig[q]].end == toks[sig[q + 1]].start:
        q += 2
        start = q
        while q < nsig and tx(q) not in ("where", "{"):
            q = bisect.bisect_right(sig, src.pair[sig[q]]) if tx(q) in ("(", "[") else q + 1
        if q == start:
            fail("member %s has an empty return type" % it.name, q)
        s.ret = collapse(text[toks[sig[start]].start : toks[sig[q - 1]].end])
    if tx(q) == "where":
        start = q + 1
        while q < nsig and tx(q) != "{":
            q = bisect.bisect_right(sig, src.pair[sig[q]]) if tx(q) in ("(", "[") else q + 1
        s.where = collapse(text[toks[sig[start]].start : toks[sig[q - 1]].end])
    return s


def make_delegate(sig, name, callee, indent="    ", width=100):
    """The delegate of M3-D6: `fn name(<params>) -> impl Future<Output = R> { self.callee(<args>) }`."""
    params = [p.decl for p in sig.params]
    args = ", ".join(p.name for p in sig.params if not p.recv)
    if any(p.recv for p in sig.params):
        call = "self.%s(%s)" % (callee, args)
    else:
        call = "Self::%s(%s)" % (callee, args)
    ret = "impl Future<Output = %s>" % (sig.ret or "()") if sig.is_async else sig.ret
    tail = " -> " + ret if ret else ""
    one = "%sfn %s%s(%s)%s" % (indent, name, sig.generics, ", ".join(params), tail)
    if len(one) + 2 <= width:
        head = one
    else:
        head = "%sfn %s%s(\n%s%s)%s" % (
            indent,
            name,
            sig.generics,
            "".join("%s%s,\n" % (indent * 2, p) for p in params),
            indent,
            tail,
        )
    if sig.where:
        clause = sig.where if sig.where.endswith(",") else sig.where + ","
        head += "\n%swhere\n%s%s\n%s{" % (indent, indent * 2, clause, indent)
    else:
        head += " {"
    return "%s\n%s%s\n%s}\n" % (head, indent * 2, call, indent)


def cmd_delegate(args):
    path = args.file
    src = read_source(path)
    items = parse_items(src, 0, len(src.toks))
    topic, suffix = args.into, args.suffix
    if not re.fullmatch(r"\w+", suffix):
        raise SplitError("--suffix %r is not an identifier tail" % suffix, path)
    blk = items[resolve_impl(items, args.impl, path)]
    info = impl_info(src, blk, path)
    if not info.trait:
        raise SplitError("%s is an inherent impl: use `split --impl` to move its members" % blk.name, path, blk.first)
    if info.generic:
        raise SplitError("%s is a generic impl (`impl<...>`): delegate does not support it" % blk.name, path, blk.first)
    if info.quals:
        raise SplitError("%s is `%s`: delegate does not support it" % (blk.name, " ".join(info.quals)), path, blk.first)
    chosen = select_members(info, args, path)
    base_path = module_path_for(path)
    eol = src.eol
    delegated, kept = [], []
    for i in chosen:
        m = info.real[i]
        if m.kind != "fn":
            raise SplitError("member %s is not a fn (a %s stays in the trait impl)" % (m.name, m.kind), path, m.first)
        if m.cfgs:
            raise SplitError("member %s carries #[%s]: it cannot be delegated" % (m.name, m.cfgs[0]), path, m.first)
        sig = parse_sig(src, m, path)
        text = make_delegate(sig, sig.name, sig.name + suffix)
        if m.last - m.first + 1 <= len(text.splitlines()) + 2:
            kept.append(m)
        else:
            delegated.append((m, sig, text))
    if not delegated:
        raise SplitError(
            "every selected member is short (%s): none is longer than its delegate plus two lines"
            % ", ".join(m.name for m in kept),
            path,
        )
    found = find_defined_fns(crate_src_dir(path), [s.name + suffix for _m, s, _t in delegated])
    for _m, sig, _t in delegated:
        hit = found.get(sig.name + suffix)
        if hit:
            raise SplitError(
                "the derived name `%s%s` is already defined at %s:%d" % (sig.name, suffix, hit[0], hit[1]), path
            )
    existing = os.path.exists(child_file(path, topic)) or os.path.exists(child_file(path, topic, True))
    target = check_child_target(path, topic, args, src, items)
    bodies = []
    for m, sig, _t in delegated:
        nt = src.toks[sig.name_tok]
        bodies.append(moved_text(src, m.first, m.last, [m], base_path, [(nt.start, nt.end, sig.name + suffix)]))
    whole_block = block_head(info, eol, derived=True) + eol.join(bodies) + "}" + eol
    new_child = write_child(path, topic, args, target if existing else None, info.dkey, bodies, whole_block, eol)
    new_parent = add_mod_decl(replace_spans(src, [(m.first, m.last, t) for m, _s, t in delegated]), path, topic)
    w = Writes()
    w.put(target, new_child, new=not existing)
    w.put(path, new_parent)
    print("delegate: %d members of %s -> %s (delegated %d, kept %d)" % (len(chosen), blk.name, target, len(delegated), len(kept)))
    for m, _s, _t in delegated:
        print("  delegated fn %s" % m.name)
    if kept:
        print("  kept whole in %s (no longer than their delegate plus two lines):" % path)
        for m in kept:
            print("    fn %s" % m.name)
    if args.dry_run:
        for (m, _s, t), body in zip(delegated, bodies):
            print("--- %s: delegate" % m.name)
            print(t, end="")
            print("--- %s: body" % m.name)
            print(body, end="")
    w.apply(args.dry_run)
    return 0


# ---------------------------------------------------------------------------------------------------------
# selfcheck
# ---------------------------------------------------------------------------------------------------------


def _check_coverage(src, items, first_line, last_line, errors, where):
    """Items must be ordered and disjoint, and every line outside them blank."""
    cursor = first_line
    for it in items:
        for no in range(cursor, it.first):
            if src.line_slice(no, no).strip():
                errors.append(SplitError("line is outside every item of %s" % where, src.path, no))
                break
        if it.first < cursor:
            errors.append(SplitError("item %s overlaps the one before" % it.name, src.path, it.first))
        cursor = it.last + 1
    for no in range(cursor, last_line + 1):
        if src.line_slice(no, no).strip():
            errors.append(SplitError("line is outside every item of %s" % where, src.path, no))
            break


def _selfcheck_impl(src, it, stats, errors):
    """The members of an impl body cover it and re-join to it byte for byte."""
    info = impl_info(src, it, strict=False)
    if info.error:
        errors.append(info.error)
        return
    if not info.aligned:
        stats["impl_skipped"] += 1
        return
    stats["impl_bodies"] += 1
    stats["impl_members"] += len(info.real)
    o, c = info.open_line, info.close_line
    if o < c:
        _check_coverage(src, info.members, o + 1, c - 1, errors, "impl %s" % it.name)
    body = src.line_slice(o + 1, c - 1) if o + 1 <= c - 1 else ""
    cursor, parts = o + 1, []
    for m in info.members:
        parts.append(src.line_slice(cursor, m.first - 1))
        parts.append(src.line_slice(m.first, m.last))
        cursor = m.last + 1
    parts.append(src.line_slice(cursor, c - 1) if cursor <= c - 1 else "")
    if "".join(parts) != body:
        errors.append(SplitError("the members of impl %s do not re-join to its body" % it.name, src.path, o + 1))


def _selfcheck_module(src, items, stats, errors, where):
    for it in items:
        if it.kind == "impl":
            _selfcheck_impl(src, it, stats, errors)
        if it.kind != "mod":
            continue
        stats["inline"] += 1
        inner = body_items(src, it)
        stats["items"] += len(inner)
        oline = src.line_of(src.toks[it.open_tok].start)
        cline = src.line_of(src.toks[it.close_tok].start)
        # a brace that shares its line with an item (`mod x { fn a() {} }`) leaves no body lines to cover
        if oline < cline and not any(i.first <= oline or i.last >= cline for i in inner):
            _check_coverage(src, inner, oline + 1, cline - 1, errors, "module %s" % it.name)
        try:
            check_aligned(src, it)
        except SplitError:
            stats["skipped"] += 1
        else:
            try:
                lines = deindent_lines(src, oline + 1, cline - 1) if oline + 1 <= cline - 1 else []
                child = "".join(lines)
                back = reindent_text(child) if child else ""
                orig = src.line_slice(oline + 1, cline - 1) if oline + 1 <= cline - 1 else ""
                if back != orig:
                    bad = next(
                        (
                            k
                            for k, (x, y) in enumerate(
                                zip(back.splitlines(True), orig.splitlines(True)), start=oline + 1
                            )
                            if x != y
                        ),
                        oline + 1,
                    )
                    errors.append(
                        SplitError("extract -> re-indent of module %s is not identical" % it.name, src.path, bad)
                    )
                else:
                    stats["roundtrip"] += 1
            except SplitError as e:
                errors.append(e)
        _selfcheck_module(src, inner, stats, errors, "module %s" % it.name)


def cmd_selfcheck(args):
    bad = False
    for f in args.files:
        errors = []
        stats = collections.Counter()
        src = read_source(f)
        joined = "".join(src.text[t.start : t.end] for t in src.toks)
        if joined != src.text:
            errors.append(SplitError("the lexer's tokens do not re-join to the file", f))
        items = parse_items(src, 0, len(src.toks))
        stats["items"] += len(items)
        _check_coverage(src, items, 1, src.nlines, errors, "the file")
        _selfcheck_module(src, items, stats, errors, "the file")
        if errors:
            bad = True
            for e in errors:
                print(e, file=sys.stderr)
            print("%s: FAILED (%d problems)" % (f, len(errors)))
        else:
            print(
                "%s: ok (%d tokens, %d items, %d inline modules, %d round-tripped, %d one-line skipped, "
                "%d impl bodies with %d members)"
                % (
                    f,
                    len(src.toks),
                    stats["items"],
                    stats["inline"],
                    stats["roundtrip"],
                    stats["skipped"],
                    stats["impl_bodies"],
                    stats["impl_members"],
                )
            )
    return 1 if bad else 0


# ---------------------------------------------------------------------------------------------------------
# verify
# ---------------------------------------------------------------------------------------------------------


def git(root, *args, check=True):
    r = subprocess.run(["git", "-C", root, *args], capture_output=True)
    if check and r.returncode != 0:
        raise SplitError("git %s failed: %s" % (" ".join(args), r.stderr.decode("utf-8", "replace").strip()))
    return r


def repo_root(path):
    r = subprocess.run(
        ["git", "-C", os.path.dirname(os.path.abspath(path)), "rev-parse", "--show-toplevel"],
        capture_output=True,
        text=True,
    )
    if r.returncode != 0:
        raise SplitError("not inside a git repository: %s" % r.stderr.strip(), path)
    return os.path.realpath(r.stdout.strip())


def existing_at(root, rev, rel):
    return git(root, "cat-file", "-e", "%s:%s" % (rev, rel), check=False).returncode == 0


_NONCONDITIONAL = re.compile(r"all|any|test|feature|\"[^\"]*\"|[(),=\s]")


def is_conditional(cfg):
    """A cfg that may differ between platforms (anything but test/feature combinations), or is never true."""
    if re.search(r"\bany\s*\(\s*\)", cfg):
        return True
    return _NONCONDITIONAL.sub("", cfg) != "cfg"


def inner_cfg(it):
    """`cfg(...)` of an inner `#![cfg(...)]` attribute item, else None."""
    m = re.match(r"#!\[\s*(cfg\s*\(.*\))\s*\]$", it.name, re.S)
    return m.group(1) if m else None


def squash(cfg):
    return re.sub(r"\s+", "", cfg)


_CFG_TOKEN = re.compile(r'[A-Za-z_]\w*|[(),=]|"(?:[^"\\]|\\.)*"')
_STRING_LIT = re.compile(r'"(?:[^"\\]|\\.)*"')


def cfg_has_test(cfg):
    """True when the attribute `cfg(..)` holds `test` as a predicate atom outside every `not(..)`: `cfg(test)`,
    `cfg(all(test, feature = "x"))` and `cfg(any(test, ..))` do; `cfg(feature = "test-support")` and
    `cfg(not(test))` do not. The one test of a test module, shared by the mod-line placement and by verify."""
    toks = _CFG_TOKEN.findall(cfg)
    if toks[:2] != ["cfg", "("]:
        return False
    negated = []  # one flag per open parenthesis: it sits under `not(..)` or an unknown predicate
    for k, t in enumerate(toks):
        if t == "(":
            negated.append((bool(negated) and negated[-1]) or toks[k - 1] not in ("cfg", "all", "any"))
        elif t == ")":
            if negated:
                negated.pop()
        elif t == "test" and toks[k - 1] in ("(", ",") and toks[k + 1 : k + 2] in ([")"], [","]) and not negated[-1]:
            return True
    return False


def cfg_attr_has_path(attr):
    """True when the attribute `cfg_attr(..)` expands, at any depth, to a `path = ".."` attribute."""
    s = _STRING_LIT.sub('""', attr)
    return re.match(r"\s*cfg_attr\s*\(", s) is not None and re.search(r"\bpath\s*=", s) is not None


def norm_use(text):
    """A `use` line without the line breaks, spaces inside braces and trailing comma rustfmt may move."""
    s = collapse(text)
    s = re.sub(r"\{\s+", "{", s)
    return re.sub(r",?\s*\}", "}", s)


class Leaf:
    __slots__ = (
        "kind", "name", "ident", "mod", "text", "canon", "is_test", "conditional", "file", "line", "last",
        "vis", "block", "bkey", "delegated", "test_only",
    )  # fmt: skip


class Block:
    """An impl block that has members: they are leaves of their own, keyed by the block's header."""

    __slots__ = ("mod", "key", "dkey", "lead", "docs", "file", "line", "last", "trait", "name")


class Collected:
    def __init__(self):
        self.leaves = []
        self.mods = collections.defaultdict(list)  # module path -> headers
        self.uses = collections.defaultdict(list)  # module path -> normalised use lines
        self.modcfgs = {}  # module path -> cfgs of its declaration
        self.decls = collections.defaultdict(list)  # module path -> (attributes, leading lines, vis) of each declaration
        self.inner_cfgs = collections.defaultdict(list)  # module path -> cfgs of its inner `#![cfg(..)]`
        self.opaque = []  # `mod x;` whose file is not part of the split: their tests are not listed
        self.inner_attrs = collections.defaultdict(list)  # module path -> its inner attributes but `#![cfg(..)]`
        self.files = []  # (label, Source) of every file of the split
        self.file_uses = collections.defaultdict(list)  # file label -> its normalised use lines
        self.blocks = []  # the impl blocks that have members
        self.spans = []  # one pseudo leaf per block header: the lines a bare name in a header sits on
        self.delegated = 0  # trait members paired with the delegate and the body they became


def leaf_lines(src, it, indent, strip):
    """The item's lines de-indented by `indent`, its visibility tokens cut out when `strip`."""
    lines = deindent_lines(src, it.first, it.last, indent)
    if strip:
        a, b = vis_span(src, it)
        hl = src.line_of(src.toks[it.head_tok].start)
        ls = src.bounds[hl - 1]
        raw = src.line_slice(hl, hl)
        cut = raw[: a - ls] + raw[b - ls :].lstrip(" \t")
        body = cut.rstrip("\r\n")
        lines[hl - it.first] = (body[indent:] if body.startswith(" " * indent) else body) + cut[len(body) :]
    return lines


def make_leaf(src, it, modpath, indent, label, cfgs, block=None, name=None, test_only=False):
    leaf = Leaf()
    leaf.kind, leaf.name, leaf.ident = it.kind, name or it.name, it.ident
    leaf.mod = modpath
    strip = it.kind in _VIS_KINDS and bool(it.vis)
    text = "".join(leaf_lines(src, it, indent, strip))
    if not text.endswith("\n"):
        text += "\n"
    leaf.text = placeholder_rewrite(text, modpath)
    leaf.canon = None
    leaf.is_test = it.is_test
    leaf.test_only = test_only or it.is_test or any(cfg_has_test(c) for c in it.cfgs)
    leaf.conditional = any(is_conditional(c) for c in cfgs + it.cfgs)
    leaf.file, leaf.line, leaf.last = label, it.first, it.last
    leaf.vis = it.vis if it.kind in _VIS_KINDS else ""
    leaf.block, leaf.bkey, leaf.delegated = block, (block.key if block else None), False
    return leaf


def collect(src, items, modpath, mod_dir, depth, label, cfgs, out, expand):
    if depth == 0:
        out.files.append((label, src))
    inner = []
    for it in items:
        if it.kind == "inner_attr":
            c = inner_cfg(it)
            if c:
                inner.append(c)
            else:
                out.inner_attrs[modpath].append(squash(it.name))
    if inner:
        out.inner_cfgs[modpath].extend(inner)
        cfgs = cfgs + inner
    for it in items:
        k = it.kind
        if k in ("inner_attr", "inner_doc", "trailing"):
            continue
        if k == "use":
            line = norm_use(src.line_slice(it.first, it.last))
            out.uses[modpath].append(line)
            out.file_uses[label].append(line)
            continue
        if k in ("mod", "modfile"):
            mp = modpath + (it.ident,)
            for a in it.attrs:
                if cfg_attr_has_path(a):
                    raise SplitError(
                        "mod %s carries #[%s], which expands to a #[path]; verify does not follow it" % (it.ident, a),
                        src.path,
                        it.first,
                    )
            out.mods[mp].append((it.lead_text, it.vis, it.ident))
            out.modcfgs[mp] = list(it.cfgs)
            out.decls[mp].append((list(it.attrs), it.lead_text, it.vis))
            if k == "mod":
                collect(src, body_items(src, it), mp, os.path.join(mod_dir, it.ident), depth + 1, label,
                        cfgs + it.cfgs, out, expand)  # fmt: skip
            else:
                found = expand(mod_dir, it, src) if expand is not None else None
                if found:
                    flabel, fsrc, fdir = found
                    collect(fsrc, parse_items(fsrc, 0, len(fsrc.toks)), mp, fdir, 0, flabel, cfgs + it.cfgs, out, expand)
                else:
                    out.opaque.append(mp)
            continue
        if k == "impl":
            info = impl_info(src, it, strict=False)
            if info.aligned and info.real:
                blk = Block()
                blk.mod, blk.key, blk.dkey, blk.lead, blk.docs = modpath, info.key, info.dkey, it.lead_text, info.docs
                blk.file, blk.line, blk.last, blk.trait, blk.name = label, it.first, it.last, info.trait, it.name
                out.blocks.append(blk)
                head = Leaf()
                head.kind, head.name, head.ident, head.mod = "impl_header", it.name, "", modpath
                head.file, head.line, head.last = label, it.first, info.open_line
                out.spans.append(head)
                block_test = any(cfg_has_test(c) for c in it.cfgs)
                for m in info.real:
                    out.leaves.append(
                        make_leaf(
                            src, m, modpath, 4 * (depth + 1), label, cfgs, blk, "%s :: %s" % (it.name, m.name), block_test
                        )
                    )
                continue
        out.leaves.append(make_leaf(src, it, modpath, 4 * depth, label, cfgs))


def canonicalize(root, leaves, tag):
    """Format all leaf texts in one file with the repo's rustfmt; fill `leaf.canon`. The members of an impl block
    go through rustfmt inside a wrapper block (`impl __Frame { ... }`), so that it sees methods."""
    if not leaves:
        return
    units = []
    for l in leaves:
        if l.block is not None and units and units[-1][0].block is l.block:
            units[-1].append(l)
        else:
            units.append([l])
    texts = [
        u[0].text if u[0].block is None else "impl __Frame {\n" + "\n".join(reindent_text(l.text, 4) for l in u) + "}\n"
        for u in units
    ]
    with tempfile.TemporaryDirectory(prefix="split-rs-") as d:
        path = os.path.join(d, tag + ".rs")
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write("\n".join(texts))
        cmd = ["rustfmt", "--edition", "2024"]
        cfg = os.path.join(root, "rustfmt.toml")
        if os.path.isfile(cfg):
            cmd += ["--config-path", cfg]
        r = subprocess.run(cmd + [path], cwd=root, capture_output=True, text=True)
        if r.returncode != 0:
            tail = "\n".join((r.stderr or r.stdout).strip().splitlines()[:12])
            raise SplitError("rustfmt failed on the %s items:\n%s" % (tag, tail))
        fsrc = read_source(path)
        fitems = parse_items(fsrc, 0, len(fsrc.toks))
        fitems = [i for i in fitems if i.kind != "trailing"]
        if len(fitems) != len(units):
            raise SplitError(
                "rustfmt changed the number of %s items (%d -> %d)" % (tag, len(units), len(fitems))
            )
        for u, it in zip(units, fitems):
            if u[0].block is None:
                u[0].canon = fsrc.line_slice(it.first, it.last).rstrip() + "\n"
                continue
            info = impl_info(fsrc, it, strict=False)
            if info.error or len(info.real) != len(u):
                raise SplitError("rustfmt changed the number of members of a %s block (%s)" % (tag, u[0].name))
            for l, m in zip(u, info.real):
                l.canon = "".join(deindent_lines(fsrc, m.first, m.last, 4)).rstrip() + "\n"


def module_path_of(rel):
    m = re.search(r"^(?:.*/)?src/(.+)\.rs$", rel)
    if not m:
        return None
    parts = m.group(1).split("/")
    if parts[-1] in ("mod", "lib", "main"):
        parts.pop()
    return parts


def package_of(path):
    d = os.path.dirname(os.path.abspath(path))
    while True:
        cargo = os.path.join(d, "Cargo.toml")
        if os.path.isfile(cargo):
            with open(cargo, encoding="utf-8") as f:
                m = re.search(r'^\[package\].*?^name\s*=\s*"([^"]+)"', f.read(), re.S | re.M)
            if m:
                return m.group(1)
        parent = os.path.dirname(d)
        if parent == d:
            return None
        d = parent


def cargo_test_names(root, pkg):
    cmd = ["cargo", "test", "-p", pkg, "--all-features", "--lib", "--", "--list"]
    print("  running: %s" % " ".join(cmd), flush=True)
    r = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
    if r.returncode != 0:
        tail = "\n".join(r.stderr.strip().splitlines()[-15:])
        raise SplitError("`%s` failed:\n%s" % (" ".join(cmd), tail))
    names = []
    for line in r.stdout.splitlines():
        m = re.match(r"^(.+): (test|benchmark)$", line)
        if m:
            names.append(m.group(1))
    return names


def _compatible(before, after, new_mods):
    if before == after:
        return True
    if len(after) != len(before) + 1:
        return False
    for i in range(len(after)):
        if after[:i] + after[i + 1 :] == before:
            return after[: i + 1] in new_mods
    return False


def _augment(i, seen, bs, as_, match, new_mods):
    """One step of bipartite matching: try to give before-test i an after-test (Kuhn's algorithm)."""
    for j in sorted(range(len(as_)), key=lambda j: as_[j] != bs[i]):  # the very module first: a block that stayed
        a = as_[j]
        if j in seen or not _compatible(bs[i], a, new_mods):
            continue
        seen.add(j)
        if j not in match or _augment(match[j], seen, bs, as_, match, new_mods):
            match[j] = i
            return True
    return False


def match_pairs(before, after, new_mods):
    """One-to-one pairing of before entries to after entries of the same key whose modules are `_compatible`.

    Both are lists of (module path, key). Returns (the (before index, after index) pairs, the indexes of the
    unmatched before entries, of the unmatched after entries)."""
    groups = collections.defaultdict(lambda: ([], []))
    for n, (_mp, key) in enumerate(before):
        groups[key][0].append(n)
    for n, (_mp, key) in enumerate(after):
        groups[key][1].append(n)
    pairs, ub, ua = [], [], []
    for bi, ai in groups.values():
        bs = [before[n][0] for n in bi]
        as_ = [after[n][0] for n in ai]
        match = {}
        for i in range(len(bs)):
            _augment(i, set(), bs, as_, match, new_mods)
        matched_b = set(match.values())
        pairs += [(bi[i], ai[j]) for j, i in match.items()]
        ub += [bi[i] for i in range(len(bs)) if i not in matched_b]
        ua += [ai[j] for j in range(len(as_)) if j not in match]
    return sorted(pairs), sorted(ub), sorted(ua)


def match_keyed(before, after, new_mods):
    """match_pairs without the pairs: (indexes of the unmatched before entries, of the unmatched after ones)."""
    _pairs, ub, ua = match_pairs(before, after, new_mods)
    return ub, ua


def match_tests(before, after, new_mods):
    """One-to-one pairing of before tests to after tests of the same name: (unmatched before, unmatched after)."""
    ub, ua = match_keyed(before, after, new_mods)
    return sorted((before[i] for i in ub), key=lambda e: e[1]), sorted((after[j] for j in ua), key=lambda e: e[1])


def fmt_mod(mp):
    return "::".join(mp) if mp else "<root>"


_DEFINING = frozenset(("fn", "let", "mut", "ref", "const", "static", "struct", "enum", "union", "trait", "type", "mod"))
_MOVABLE = ("fn", "struct", "enum", "union", "trait", "type", "const", "static")
_SUPER_GLOB = "use super::*;"


def bare_uses(src, names):
    """(name, line) of each identifier of `names` that reaches its item through no path: not behind `::` or
    `.` (a method or field), not being defined or bound (`fn x`, `let x`), not a field or parameter name
    (`x:`). Strings and comments are no identifiers."""
    found = []
    sig = src.sig
    for k, i in enumerate(sig):
        t = src.toks[i]
        if t.kind != "ident":
            continue
        name = src.tx(i)
        if name not in names:
            continue
        prev = src.tx(sig[k - 1]) if k else ""
        nxt = src.tx(sig[k + 1]) if k + 1 < len(sig) else ""
        if prev in ("::", ".") or prev in _DEFINING or nxt == ":":
            continue
        found.append((name, src.line_of(t.start)))
    return found


def _inherited_cfgs(c, mp):
    """The squashed cfgs on the declarations and in the inner attributes of every module above `mp`."""
    got = set()
    for k in range(len(mp)):
        got.update(squash(x) for x in c.inner_cfgs.get(mp[:k], []))
        got.update(squash(x) for x in c.modcfgs.get(mp[:k], []))
    return got


def check_cfgs(before, after, new_mods):
    """A cfg the host may not satisfy takes a module's tests out of the build while the static lists still
    match, and so does a feature (a plain `cargo test` leaves it off). So a module the split adds may carry
    `test` and what an ancestor module already carries, as its declaration's cfg and as its `#![cfg]` (D4);
    a module the base had may gain a `#![cfg]` only where it repeats a cfg it had there, and may not lose one."""
    problems = []
    for mp in sorted(new_mods):
        allowed = {"cfg(test)"} | _inherited_cfgs(after, mp)
        decl = {squash(c) for c in after.modcfgs.get(mp, [])}
        for c in after.modcfgs.get(mp, []):
            if squash(c) not in allowed:
                problems.append(
                    "new module %s is declared under #[%s], which is neither `test` nor a cfg an ancestor module carries"
                    % (fmt_mod(mp), c)
                )
        for c in after.inner_cfgs.get(mp, []):
            if squash(c) not in allowed | decl:
                problems.append(
                    "new module %s carries #![%s], which is neither `test` nor a cfg its declaration or an ancestor carries"
                    % (fmt_mod(mp), c)
                )
    for mp in sorted(set(before.inner_cfgs) | set(after.inner_cfgs)):
        if mp in new_mods:
            continue
        had = collections.Counter(squash(c) for c in before.inner_cfgs.get(mp, []))
        now = collections.Counter(squash(c) for c in after.inner_cfgs.get(mp, []))
        allowed = {squash(c) for c in before.modcfgs.get(mp, [])} | set(had) | _inherited_cfgs(after, mp)
        for c in after.inner_cfgs.get(mp, []):
            if squash(c) not in allowed:
                problems.append("module %s carries #![%s], which the base does not have there" % (fmt_mod(mp), c))
        for c in sorted(had - now):
            problems.append("module %s lost #![%s]" % (fmt_mod(mp), c))
    return problems


def check_inner_attrs(before, after, new_mods):
    """Inner attributes but `#![cfg]` (`#![allow(..)]` ...): a module the base had keeps exactly its own, a module
    the split adds carries none."""
    problems = []
    for mp in sorted(set(before.inner_attrs) | set(after.inner_attrs)):
        b, a = collections.Counter(before.inner_attrs.get(mp, [])), collections.Counter(after.inner_attrs.get(mp, []))
        if mp in new_mods:
            for x in sorted(a):
                problems.append(
                    "new module %s carries the inner attribute %s; only a `#![cfg]` repeating its declaration's cfg is allowed"
                    % (fmt_mod(mp), x)
                )
            continue
        add, drop = a - b, b - a
        if add or drop:
            problems.append(
                "module %s: inner attributes changed (%s)"
                % (fmt_mod(mp), " ".join(["+" + x for x in sorted(add)] + ["-" + x for x in sorted(drop)]))
            )
    return problems


def _holds_test(c, mp):
    """The `test`-holding cfg on the declaration or in the `#![cfg]` of module `mp`, else None."""
    for x in c.modcfgs.get(mp, []) + c.inner_cfgs.get(mp, []):
        if cfg_has_test(x):
            return x
    return None


def check_new_decls(after, new_mods):
    """A module the split adds is declared exactly `mod <area>;`: no docs or comments, no visibility, no attribute
    (`#[allow]`, `#[macro_use]`, `#[doc(hidden)]`, `#[cfg_attr(..)]` ...). The one cfg it may carry is the one that
    holds `test` (on the declaration, or as `#![cfg]` in its file), and then only where every item of the module
    and of the modules below it is a test or is under a `test` cfg itself, or an ancestor module is under one
    already: a `cfg(test)` over a production item takes it out of the build without any test list noticing.
    Other cfgs are `check_cfgs`'s."""
    problems = []
    for mp in sorted(new_mods):
        name = fmt_mod(mp)
        for attrs, lead, vis in after.decls.get(mp, []):
            if vis:
                problems.append("new module %s is declared `%s mod`; a new module is declared `mod %s;`" % (name, vis, mp[-1]))
            if squash(lead) != "".join("#[%s]" % squash(a) for a in attrs):
                problems.append("new module %s is declared with docs or comments; a new module is declared `mod %s;`" % (name, mp[-1]))
            for a in attrs:
                if not re.match(r"cfg\s*\(", a):
                    problems.append(
                        "new module %s is declared under #[%s]; a new module is declared `mod %s;`" % (name, a, mp[-1])
                    )
        cfg = _holds_test(after, mp)
        if cfg is None or any(_holds_test(after, mp[:k]) for k in range(len(mp))):
            continue
        prod = [
            l
            for l in after.leaves
            if l.mod[: len(mp)] == mp
            and not l.test_only
            and not any(_holds_test(after, l.mod[:k]) for k in range(len(mp) + 1, len(l.mod) + 1))
        ]
        if prod:
            names = ", ".join("%s (%s:%d)" % (l.name, l.file, l.line) for l in prod[:5])
            more = " and %d more" % (len(prod) - 5) if len(prod) > 5 else ""
            problems.append(
                "new module %s is under #[%s] but holds production items (no `#[test]`, no test cfg): %s%s"
                % (name, cfg, names, more)
            )
    return problems


def check_uses(before, after, new_mods, allow_use):
    """(problems, admitted). A module the base had keeps its `use` lines, bar an added `use <new child>::*;`; a
    module the split adds carries `use super::*;` and, with --allow-use, whatever else the compiler asked for."""
    problems, admitted = [], []
    for mp in sorted(set(before.uses) | set(after.uses)):
        b, a = collections.Counter(before.uses.get(mp, [])), collections.Counter(after.uses.get(mp, []))
        if mp in new_mods:
            extra = a - collections.Counter([_SUPER_GLOB])
            if extra:
                lines = " ".join("+" + u for u in sorted(extra))
                if allow_use:
                    admitted.append("    %s: %s" % (fmt_mod(mp), lines))
                else:
                    problems.append(
                        "new module %s carries use lines other than `%s` (%s); --allow-use admits them"
                        % (fmt_mod(mp), _SUPER_GLOB, lines)
                    )
            continue
        add, drop = a - b, b - a
        for u in list(add):
            m = re.match(r"(?:pub(?:\([^)]*\))?\s+)?use (?:self::)?(\w+)::\*;$", u)
            if m and mp + (m.group(1),) in new_mods:
                del add[u]
        if add or drop:
            problems.append(
                "module %s: use lines changed (%s)"
                % (fmt_mod(mp), " ".join(["+" + u for u in sorted(add)] + ["-" + u for u in sorted(drop)]))
            )
    return problems, admitted


def _saw_before(at, home, new_mods):
    """Did the module `at` see an item that now sits in the module `home` by its bare name? Yes for the module the
    item came from (`home` without the modules the split added) and for everything below it, the new home aside."""
    k = len(home)
    while k and home[:k] in new_mods:
        k -= 1
    return at[:k] == home[:k] and at[: len(home)] != home


def _reexported(after, at, home):
    """Does an ancestor of the module `at` (or `at` itself) glob-import `home`, the module the item moved into?"""
    parent = home[:-1]
    if at[: len(parent)] != parent:
        return False
    pattern = re.compile(r"(?:pub(?:\([^)]*\))?\s+)?use (?:self::)?%s::\*;$" % re.escape(home[-1]))
    return any(pattern.match(u) for u in after.uses.get(parent, []))


def check_bare_uses(after, new_mods):
    """An item that moved into a new module is no longer where its callers' glob imports found it: a caller of the
    module it came from that neither defines nor imports the name may now resolve a same-named item `use super::*;`
    brings, and compile. So every such caller outside the item's file reaches it through a path or an import."""
    moved = collections.defaultdict(list)
    for l in after.leaves:
        if l.mod in new_mods and not l.is_test and l.kind in _MOVABLE and l.ident and l.block is None:
            moved[l.ident].append(l)
    if not moved:
        return []
    by_file = collections.defaultdict(list)
    for l in after.leaves + after.spans:
        by_file[l.file].append(l)
    problems = []
    for label, src in after.files:
        leaves = sorted(by_file.get(label, []), key=lambda l: l.line)
        firsts = [l.line for l in leaves]
        defined = {l.ident for l in leaves}
        imports = after.file_uses.get(label, [])
        seen = set()
        for name, line in bare_uses(src, set(moved)):
            if name in defined or name in seen:
                continue
            k = bisect.bisect_right(firsts, line) - 1
            if k < 0 or leaves[k].last < line:
                continue
            at = leaves[k].mod
            if not any(_saw_before(at, l.mod, new_mods) for l in moved[name]):
                continue
            if any(_reexported(after, at, l.mod) for l in moved[name]):
                continue
            homes = {l.mod[-1] for l in moved[name]}
            named = re.compile(r"\b%s\b" % re.escape(name))
            if any(named.search(u) or any(re.search(r"\b%s::\*;" % re.escape(h), u) for h in homes) for u in imports):
                continue
            seen.add(name)
            problems.append(
                "`%s` moved into %s but %s:%d uses it without a path, and that file neither defines nor imports it"
                " (a glob import there may resolve a same-named item)"
                % (name, ", ".join(sorted({fmt_mod(l.mod) + " (" + l.file + ")" for l in moved[name]})), label, line)
            )
    return problems


# ---------------------------------------------------------------------------------------------------------
# verify: impl members, visibility scopes, delegates and globs (CLEAN-13 M3-D8)
# ---------------------------------------------------------------------------------------------------------


def rename_fn(text, old, new):
    """`text` with the first `fn old` renamed `fn new`."""
    src = Source(text)
    sig = src.sig
    for k in range(len(sig) - 1):
        if src.tx(sig[k]) == "fn" and src.tx(sig[k + 1]) == old:
            t = src.toks[sig[k + 1]]
            return text[: t.start] + new + text[t.end :]
    raise SplitError("no `fn %s` in the member" % old)


def delegate_shape(text):
    """(name, callee) when `text` is one fn whose whole body is `self.callee(..)` or `Self::callee(..)`, else None."""
    try:
        src = Source(text)
        its = [i for i in parse_items(src, 0, len(src.toks)) if i.kind != "trailing"]
        if len(its) != 1 or its[0].kind != "fn":
            return None
        it = its[0]
        sig = parse_sig(src, it, "<member>")
    except SplitError:
        return None
    close = it.end_tok
    opened = src.pair[close]
    inner = [i for i in src.sig if opened < i < close]
    words = [src.tx(i) for i in inner]
    if len(words) < 5 or words[3] != "(" or src.pair[inner[3]] != inner[-1]:
        return None
    if (words[0], words[1]) not in (("self", "."), ("Self", "::")):
        return None
    return sig.name, words[2]


def delegate_extras(text):
    """What a delegate carries that the generator's never does and `norm_tokens` does not see (M3-D6): leading
    docs, comments or attributes, or a comment anywhere in it. "" when it carries none."""
    src = Source(text)
    its = [i for i in parse_items(src, 0, len(src.toks)) if i.kind != "trailing"]
    if its and its[0].lead_text:
        return "leading lines (%s)" % collapse(its[0].lead_text)
    if any(t.kind in ("line", "block") for t in src.toks):
        return "a comment"
    return ""


def pair_delegations(after, new_mods):
    """M3-D8 (c): a trait member of the after side that equals the generator's delegate for an inherent member
    `<name><suffix>` of its derived block is paired with it. The body is renamed back (and counted as a member of
    the trait block, vis dropped) and the delegate is consumed. Returns problems."""
    problems = []
    inherent = collections.defaultdict(list)
    for l in after.leaves:
        if l.block is not None and not l.block.trait and l.kind == "fn":
            inherent[(l.bkey, l.ident)].append(l)
    drop = set()
    for d in after.leaves:
        if d.block is None or not d.block.trait or d.kind != "fn" or d.vis or d.last - d.line > 40:
            continue
        if d.block.dkey is None:
            continue
        shape = delegate_shape(d.text)
        if shape is None:
            continue
        name, callee = shape
        if callee == name or not callee.startswith(name):
            continue
        for i in inherent.get((d.block.dkey, callee), []):
            if i.delegated or i.mod[:-1] != d.mod or i.mod not in new_mods:
                continue
            try:
                isrc = Source(i.text)
                isig = parse_sig(isrc, [x for x in parse_items(isrc, 0, len(isrc.toks)) if x.kind != "trailing"][0], i.file)
            except SplitError:
                continue
            if norm_tokens(make_delegate(isig, name, callee)) != norm_tokens(d.text):
                continue
            i.delegated = True
            extra = delegate_extras(d.text)
            if extra:
                problems.append(
                    "the delegate %s (%s:%d) carries %s; a delegate carries none" % (name, d.file, d.line, extra)
                )
            if i.vis != "pub(super)":
                problems.append(
                    "the body %s (%s:%d) of a delegate must be `pub(super)`, it is `%s`"
                    % (callee, i.file, i.line, i.vis or "private")
                )
            i.text = rename_fn(i.text, callee, name)
            i.ident, i.name, i.bkey, i.vis, i.block = name, "%s :: %s" % (d.block.name, name), d.bkey, "", d.block
            drop.add(id(d))
            after.delegated += 1
            break
    after.leaves = [l for l in after.leaves if id(l) not in drop]
    return problems


def check_scopes(before, after, pairs, base_path):
    """M3-D8 (b): a paired item or member keeps its visibility scope. Private items that stayed private only
    moved down (a plain split without --vis), which the compiler checks."""
    problems = []
    for bi, aj in pairs:
        b, a = before.leaves[bi], after.leaves[aj]
        if b.vis == "" and a.vis == "":
            continue
        sb, sa = scope_of(b.vis, b.mod, base_path), scope_of(a.vis, a.mod, base_path)
        if sb != sa:
            problems.append(
                "visibility of %s %s changed: `%s` in %s before (reach %s), `%s` in %s after (reach %s) (%s:%d)"
                % (a.kind, a.name, b.vis or "private", fmt_mod(b.mod), sb, a.vis or "private", fmt_mod(a.mod), sa, a.file, a.line)
            )
    return problems


def check_blocks(before, after, new_mods):
    """M3-D8 (a): the blocks the base had keep their docs and attributes (and their members: an emptied block is
    an item of its own that the base does not have); a block new in a child carries no docs and a header the base
    had, or the derived header of a delegated trait impl."""
    problems = []
    ub, ua = match_keyed(
        [(b.mod, (b.key, b.lead)) for b in before.blocks], [(b.mod, (b.key, b.lead)) for b in after.blocks], new_mods
    )
    for i in ub:
        b = before.blocks[i]
        problems.append(
            "impl block %s (%s:%d) is missing, or lost its docs or attributes, or sits in a module that is not its own"
            % (b.name, b.file, b.line)
        )
    for j in ua:
        a = after.blocks[j]
        if a.mod not in new_mods:
            problems.append("new impl block %s in %s, a module the base had (%s:%d)" % (a.name, fmt_mod(a.mod), a.file, a.line))
        elif a.docs:
            problems.append("new impl block %s carries docs (%s:%d)" % (a.name, a.file, a.line))
        elif not any(
            a.key in (b.key, b.dkey) and _compatible(b.mod, a.mod, new_mods) for b in before.blocks
        ):
            problems.append("new impl block %s has a header the base does not have (%s:%d)" % (a.name, a.file, a.line))
    return problems


_GLOB_USE = re.compile(r"(pub(?:\([^)]*\))?\s+)?use (?:self::)?(\w+)::\*;$")


def check_globs(after, new_mods, base_path):
    """M3-D8 (d): a free item that moved from the file's own module into a new child and is wider than the file's
    private scope needs a glob `<vis> use <area>::*;` there at least that wide, so that paths into the file's
    module keep resolving. (Items that move between modules below the file's own, like the tests of an M1 split,
    are not reached from outside.)"""
    globs = collections.defaultdict(list)  # (parent, area) -> vis texts
    for mp, lines in after.uses.items():
        for u in lines:
            m = _GLOB_USE.match(u)
            if m:
                globs[(mp, m.group(2))].append(re.sub(r"\s+", " ", m.group(1) or "").strip())
    problems = []
    for l in after.leaves:
        if l.block is not None or l.mod not in new_mods or l.is_test or l.kind not in _MOVABLE or not l.ident:
            continue
        parent, area = l.mod[:-1], l.mod[-1]
        if parent:
            continue
        reach = scope_of(l.vis, l.mod, base_path)
        if scope_covers(scope_of("", parent, base_path), reach):
            continue
        seen = globs.get((parent, area))
        if not seen:
            problems.append(
                "%s %s (%s:%d) is wider than %s's private scope but %s has no `use %s::*;` glob"
                % (l.kind, l.ident, l.file, l.line, fmt_mod(parent), fmt_mod(parent), area)
            )
        elif not any(scope_covers(scope_of(v, parent, base_path), reach) for v in seen):
            problems.append(
                "%s %s (%s:%d) reaches %s but the glob `use %s::*;` of %s is narrower than that"
                % (l.kind, l.ident, l.file, l.line, reach, area, fmt_mod(parent))
            )
    return problems


def verify_file(path, args, root, rev):
    path = os.path.abspath(path)
    rel = os.path.relpath(path, root).replace(os.sep, "/")
    r = git(root, "show", "%s:%s" % (rev, rel), check=False)
    if r.returncode != 0:
        raise SplitError("%s does not exist at %s" % (rel, rev), path)
    before_src = Source(r.stdout.decode("utf-8"), "%s:%s" % (rev[:10], rel))
    after_src = read_source(path)

    def expand(mod_dir, it, src):
        pathed = [m.group(1) for m in (re.match(r'path\s*=\s*"([^"]*)"', a) for a in it.attrs) if m]
        if pathed:
            target = os.path.normpath(os.path.join(os.path.dirname(src.path), pathed[0]))
            if existing_at(root, rev, os.path.relpath(target, root).replace(os.sep, "/")):
                return None
            raise SplitError(
                "mod %s carries #[path] to a file that is new since %s; verify only follows plain modules"
                % (it.ident, rev[:10]),
                src.path,
                it.first,
            )
        cands = [os.path.join(mod_dir, it.ident + ".rs"), os.path.join(mod_dir, it.ident, "mod.rs")]
        for c in cands:
            if os.path.exists(c):
                crel = os.path.relpath(c, root).replace(os.sep, "/")
                if existing_at(root, rev, crel):
                    return None
                fsrc = read_source(c)
                return crel, fsrc, os.path.join(mod_dir, it.ident)
        for c in cands:
            if existing_at(root, rev, os.path.relpath(c, root).replace(os.sep, "/")):
                return None
        raise SplitError(
            "mod %s; has no file (looked for %s)" % (it.ident, " and ".join(os.path.relpath(c, root) for c in cands)),
            src.path,
            it.first,
        )

    before, after = Collected(), Collected()
    mdir = child_dir(path)
    collect(before_src, parse_items(before_src, 0, len(before_src.toks)), (), mdir, 0, rel, [], before, None)
    collect(after_src, parse_items(after_src, 0, len(after_src.toks)), (), mdir, 0, rel, [], after, expand)
    new_mods = {mp for mp in after.mods if mp not in before.mods}
    problems = pair_delegations(after, new_mods)
    canonicalize(root, before.leaves, "before")
    canonicalize(root, after.leaves, "after")

    # 1-3: items and modules. An item is paired by its text, its impl block's header and its module: the same
    # module, or that module with one module the split adds inserted (the rule the tests follow, below).
    pairs, ub, ua = match_pairs(
        [(l.mod, (l.bkey, l.canon)) for l in before.leaves], [(l.mod, (l.bkey, l.canon)) for l in after.leaves], new_mods
    )
    only_before = [before.leaves[i] for i in ub]
    only_after = [after.leaves[j] for j in ua]
    report = []
    if only_before or only_after:
        problems.append("%d items differ (%d only before, %d only after)" % (len(only_before) + len(only_after), len(only_before), len(only_after)))
        pool = collections.defaultdict(list)
        for l in only_after:
            pool[(l.kind, l.name)].append(l)
        for b in only_before:
            cand = pool.get((b.kind, b.name))
            if cand:
                a = cand.pop(0)
                report.append("--- %s %s (before, %s)" % (b.kind, b.name, fmt_mod(b.mod)))
                report.append("+++ %s %s (after, %s, %s:%d)" % (a.kind, a.name, fmt_mod(a.mod), a.file, a.line))
                diff = list(difflib.unified_diff(b.canon.splitlines(), a.canon.splitlines(), lineterm="", n=2))
                if not diff:
                    report.append("    the same item, in a module that is neither its own nor its own with one new module inserted")
                report.extend(diff[2:60])
                if len(diff) > 60:
                    report.append("... (%d more diff lines)" % (len(diff) - 60))
            else:
                report.append("only before: %s %s (%s)" % (b.kind, b.name, fmt_mod(b.mod)))
        for rest in pool.values():
            for a in rest:
                report.append("only after: %s %s (%s, %s:%d)" % (a.kind, a.name, fmt_mod(a.mod), a.file, a.line))
    for mp, headers in sorted(before.mods.items()):
        if sorted(after.mods.get(mp, [])) != sorted(headers):
            problems.append("module header of %s changed or the module is missing" % fmt_mod(mp))
            report.append("module %s: before %s, after %s" % (fmt_mod(mp), headers, after.mods.get(mp)))
    for mp in sorted(after.mods):
        if mp not in before.mods and mp[:-1] and mp[:-1] not in before.mods:
            problems.append("new module %s is not a child of an existing module" % fmt_mod(mp))
    problems += check_cfgs(before, after, new_mods)
    problems += check_new_decls(after, new_mods)
    problems += check_inner_attrs(before, after, new_mods)
    use_problems, admitted = check_uses(before, after, new_mods, getattr(args, "allow_use", False))
    problems += use_problems
    problems += check_bare_uses(after, new_mods)
    base_path = module_path_for(path)
    problems += check_scopes(before, after, pairs, base_path)
    problems += check_blocks(before, after, new_mods)
    problems += check_globs(after, new_mods, base_path)

    # 4: static test lists
    tb = [(l.mod, l.ident) for l in before.leaves if l.is_test]
    ta = [(l.mod, l.ident) for l in after.leaves if l.is_test]
    ub, ua = match_tests(tb, ta, new_mods)
    for mp, ident in ub:
        problems.append("test %s::%s is missing after" % (fmt_mod(mp), ident))
    for mp, ident in ua:
        problems.append("test %s::%s appears after but not before (or sits in the wrong module)" % (fmt_mod(mp), ident))

    # 5: cargo
    cargo_note = "cargo skipped"
    if not args.no_cargo:
        base_path = module_path_of(rel)
        if base_path is None:
            raise SplitError("cannot derive a module path from %s (no src/ directory); use --no-cargo" % rel, path)
        pkg = args.crate or package_of(path)
        if not pkg:
            raise SplitError("cannot find the package of %s; pass --crate PKG" % rel, path)
        prefix = "::".join(base_path)
        static = collections.Counter()
        cond = collections.Counter()
        for l in after.leaves:
            if l.is_test:
                name = "::".join(list(base_path) + list(l.mod) + [l.ident])
                (cond if l.conditional else static)[name] += 1
        opaque = ["::".join(list(base_path) + list(mp)) for mp in after.opaque]

        def listed_here(n):
            if prefix and n != prefix and not n.startswith(prefix + "::"):
                return False
            return not any(n.startswith(o + "::") for o in opaque)

        listed = collections.Counter(n for n in cargo_test_names(root, pkg) if listed_here(n))
        missing = static - listed
        extra = listed - static - cond
        for n, c in sorted(missing.items()):
            problems.append("cargo does not list %s (x%d)" % (n, c))
        for n, c in sorted(extra.items()):
            problems.append("cargo lists %s (x%d) that no static test item explains (a macro-generated test?)" % (n, c))
        cargo_note = "cargo %d/%d" % (sum(listed.values()), sum(static.values()) + sum(cond.values()))
        if cond:
            cargo_note += " (%d cfg-conditional)" % sum(cond.values())

    # report
    print("verify %s against %s" % (rel, rev[:12]))
    dests = collections.OrderedDict()
    for l in after.leaves:
        d = dests.setdefault(l.file, [0, 0, 0])
        d[0] += 1
        d[1] += 1 if l.is_test else 0
        d[2] += 1 if l.block is not None else 0
    print("  items per file after (before: %d items in %s):" % (len(before.leaves), rel))
    for f, (n, t, mem) in dests.items():
        print(
            "    %s: %d items, %d tests%s%s"
            % (f, n, t, ", %d members" % mem if mem else "", "  (kept in place)" if f == rel else "")
        )
    if after.delegated:
        print("  delegated %d trait members: each delegate is the generator's, each body matches its base member" % after.delegated)
    kept = [l.name for l in after.leaves if l.file == rel]
    if kept and len(kept) <= 12:
        print("  kept in %s: %s" % (rel, ", ".join(kept)))
    uses = []
    for mp in sorted(set(before.uses) | set(after.uses)):
        b, a = collections.Counter(before.uses.get(mp, [])), collections.Counter(after.uses.get(mp, []))
        add, drop = a - b, b - a
        if add or drop:
            uses.append("    %s: %s" % (fmt_mod(mp), " ".join(["+" + u for u in sorted(add)] + ["-" + u for u in sorted(drop)])))
    if uses:
        print("  use lines that differ:")
        for u in uses:
            print(u)
    if admitted:
        print("  admitted by --allow-use (new modules that carry more than `%s`):" % _SUPER_GLOB)
        for u in admitted:
            print(u)
    print("  tests: %d before, %d after" % (len(tb), len(ta)))
    for ln in report:
        print(ln)
    if problems:
        for p in problems:
            print("FAIL %s: %s" % (rel, p))
        print("verify FAILED %s: %d problems" % (rel, len(problems)))
        return False
    members = sum(1 for l in after.leaves if l.block is not None)
    shape = " (%d members, delegated %d)" % (members, after.delegated) if members or after.delegated else ""
    print(
        "verify ok %s: %d items identical%s, tests %d/%d (%s), base %s"
        % (rel, len(after.leaves), shape, len(ta), len(tb), cargo_note, rev[:12])
    )
    return True


def cmd_verify(args):
    ok = True
    printed = set()
    for f in args.files:
        root = repo_root(f)
        rev = args.base
        if not rev:
            r = git(root, "merge-base", "HEAD", "main", check=False)
            if r.returncode != 0:
                raise SplitError("cannot find `git merge-base HEAD main`; pass --base REV", f)
            rev = r.stdout.decode().strip()
            if rev not in printed:
                print("base %s (git merge-base HEAD main)" % rev)
                printed.add(rev)
        else:
            full = git(root, "rev-parse", "--verify", rev + "^{commit}", check=False)
            if full.returncode != 0:
                raise SplitError("unknown revision %r" % rev, f)
            rev = full.stdout.decode().strip()
        ok = verify_file(f, args, root, rev) and ok
    return 0 if ok else 1


# ---------------------------------------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------------------------------------


def build_parser():
    ap = argparse.ArgumentParser(prog="split-rs.py", description="Move Rust modules between files and prove it.")
    sub = ap.add_subparsers(dest="cmd", required=True)

    o = sub.add_parser("outline", help="one line per item of a file or an inline module")
    o.add_argument("file")
    o.add_argument("--module", help="inline module path inside FILE, e.g. tests or tests::relay")
    o.add_argument("--impl", metavar="IMPL", help="list the members of one impl block of FILE: its name as outline prints it, or L<first>")
    o.set_defaults(fn=cmd_outline)

    e = sub.add_parser("extract", help="turn an inline module into a file")
    e.add_argument("file")
    e.add_argument("--module", required=True)
    e.add_argument("--mod-rs", action="store_true", help="write <dir>/NAME/mod.rs instead of <dir>/NAME.rs")
    e.add_argument("--doc", help="text of the new file's //! line")
    e.add_argument("--inner-cfg", action="store_true", help="copy the declaration's #[cfg] as #![cfg] (D4)")
    e.add_argument("--dry-run", action="store_true")
    e.set_defaults(fn=cmd_extract)

    s = sub.add_parser("split", help="move items of a module file into a topic module")
    s.add_argument("file")
    s.add_argument("--into", required=True, metavar="TOPIC")
    s.add_argument("--span", action="append", metavar="FIRST..LAST")
    s.add_argument("--item", action="append", metavar="NAME")
    s.add_argument("--doc")
    s.add_argument("--append", action="store_true")
    s.add_argument("--vis", action="store_true", help="production mode: keep every item's reach (M3-D2) and add the glob (M3-D4)")
    s.add_argument("--impl", metavar="IMPL", help="--span/--item name members of this inherent impl block; they move into a block of the child")
    s.add_argument("--dry-run", action="store_true")
    s.set_defaults(fn=cmd_split)

    g = sub.add_parser("delegate", help="move the bodies of a trait impl's members into an inherent block of a child")
    g.add_argument("file")
    g.add_argument("--impl", required=True, metavar="IMPL")
    g.add_argument("--into", required=True, metavar="AREA")
    g.add_argument("--span", action="append", metavar="FIRST..LAST")
    g.add_argument("--item", action="append", metavar="NAME")
    g.add_argument("--suffix", default="_impl", help="appended to the name of each moved body (default _impl)")
    g.add_argument("--doc")
    g.add_argument("--append", action="store_true")
    g.add_argument("--dry-run", action="store_true", help="print the delegates and the bodies as well")
    g.set_defaults(fn=cmd_delegate)

    h = sub.add_parser("hoist", help="move items of a child module file back into its parent")
    h.add_argument("file")
    h.add_argument("--item", action="append", required=True, metavar="NAME")
    h.add_argument("--dry-run", action="store_true")
    h.set_defaults(fn=cmd_hoist)

    v = sub.add_parser("verify", help="prove the working tree is a pure move of FILE at a base revision")
    v.add_argument("--base", metavar="REV", help="default: git merge-base HEAD main")
    v.add_argument("--crate", metavar="PKG")
    v.add_argument("--no-cargo", action="store_true")
    v.add_argument(
        "--allow-use", action="store_true", help="admit use lines other than `use super::*;` in the modules the split adds"
    )
    v.add_argument("files", nargs="+", metavar="FILE")
    v.set_defaults(fn=cmd_verify)

    c = sub.add_parser("selfcheck", help="lexer round trip, balanced modules and extract round trip, no writes")
    c.add_argument("files", nargs="+", metavar="FILE")
    c.set_defaults(fn=cmd_selfcheck)
    return ap


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        return args.fn(args)
    except SplitError as e:
        print(e, file=sys.stderr)
        return 1
    except BrokenPipeError:  # `... | head`
        os.dup2(os.open(os.devnull, os.O_WRONLY), sys.stdout.fileno())
        return 0
    except (OSError, subprocess.CalledProcessError) as e:  # a file that will not open, git/rustfmt/cargo that is not there
        print("split-rs: %s" % e, file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
