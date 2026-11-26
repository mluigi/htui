#!/usr/bin/env python3
"""Move Rust modules between files without retyping them (CLEAN-13).

  python3 -I scripts/split-rs.py outline FILE [--module tests[::nested]]
  python3 -I scripts/split-rs.py extract FILE --module NAME [--mod-rs] [--doc TEXT] [--inner-cfg] [--dry-run]
  python3 -I scripts/split-rs.py split FILE --into TOPIC (--span FIRST..LAST)... (--item NAME)... \\
                                 [--doc TEXT] [--append] [--dry-run]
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


def rewrite_down(text):
    """D6, moving one level down: each path-leading `super` gets one more `super::` in front."""
    chains, sig, toks = path_chains(text)
    edits = []
    for chain in chains:
        t = toks[sig[chain[0]]]
        if text[t.start : t.end] == "super":
            edits.append((t.start, t.start, "super::"))
    return _apply(text, edits)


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


def self_paths(text):
    """How many path-leading `self::` chains the text has (they stop resolving when code moves down)."""
    chains, sig, toks = path_chains(text)
    return sum(1 for c in chains if text[toks[sig[c[0]]].start : toks[sig[c[0]]].end] == "self")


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


def remove_spans(src, spans):
    """The file text without the line spans (sorted, disjoint): blank lines left at a seam collapse to one."""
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


def cmd_outline(args):
    src = read_source(args.file)
    items, node, lines = module_items(src, args.module)
    here, nested, mods = count_tests(src, items)
    label = args.file + ("::" + args.module if args.module else "")
    print(
        "# %s: %d lines, %d tests (%d at top level, %d in %d nested modules), %d items"
        % (label, lines, here + nested, here, nested, mods, len(items))
    )
    for it in items:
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
        print("L%d-%d %s%s" % (it.first, it.last, name, flags))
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


def cmd_split(args):
    path = args.file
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
        explicit.add(k)
        chosen.add(k)
    if not chosen:
        raise SplitError("nothing selected: give --span and/or --item", path)
    moved, kept = [], []
    for k in sorted(chosen):
        it = items[k]
        if k in explicit or movable(it):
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
    self_uses = 0
    for it in moved:
        t = item_text(src, it)
        self_uses += self_paths(t)
        texts.append(rewrite_down(t))
    chunk = eol.join(texts)
    if existing:
        old = read_source(target).text
        if old and not old.endswith("\n"):
            old += eol
        new_topic = old + eol + chunk
    else:
        doc = args.doc or "The `%s` topic of `%s`." % (topic, module_name_of(path))
        new_topic = doc_lines(doc, eol) + eol + "use super::*;" + eol + eol + chunk
    new_parent = add_mod_line(remove_spans(src, spans_of(moved)), path, topic)
    w = Writes()
    w.put(target, new_topic, new=not existing)
    w.put(path, new_parent)
    tests = sum(1 for i in moved if i.is_test)
    print("split: %d items (%d tests) -> %s" % (len(moved), tests, target))
    for it in moved:
        print("  moved %s %s%s" % (it.kind, it.name, " [test]" if it.is_test else ""))
    if kept:
        print("  kept in %s (use, macro_rules!, mod and visible items stay, D3):" % path)
        for it in kept:
            print("    %s %s" % (it.kind, it.name))
    if self_uses:
        print(
            "  note: %d `self::` path(s) in the moved items now name the topic, not the parent" % self_uses
        )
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


def _selfcheck_module(src, items, stats, errors, where):
    for it in items:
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
                "%s: ok (%d tokens, %d items, %d inline modules, %d round-tripped, %d one-line skipped)"
                % (f, len(src.toks), stats["items"], stats["inline"], stats["roundtrip"], stats["skipped"])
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


def norm_use(text):
    """A `use` line without the line breaks, spaces inside braces and trailing comma rustfmt may move."""
    s = collapse(text)
    s = re.sub(r"\{\s+", "{", s)
    return re.sub(r",?\s*\}", "}", s)


class Leaf:
    __slots__ = ("kind", "name", "ident", "mod", "text", "canon", "is_test", "conditional", "file", "line", "last")


class Collected:
    def __init__(self):
        self.leaves = []
        self.mods = collections.defaultdict(list)  # module path -> headers
        self.uses = collections.defaultdict(list)  # module path -> normalised use lines
        self.modcfgs = {}  # module path -> cfgs of its declaration
        self.inner_cfgs = collections.defaultdict(list)  # module path -> cfgs of its inner `#![cfg(..)]`
        self.opaque = []  # `mod x;` whose file is not part of the split: their tests are not listed
        self.inner_attrs = collections.defaultdict(list)  # module path -> its inner attributes but `#![cfg(..)]`
        self.files = []  # (label, Source) of every file of the split
        self.file_uses = collections.defaultdict(list)  # file label -> its normalised use lines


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
            out.mods[mp].append((it.lead_text, it.vis, it.ident))
            out.modcfgs[mp] = list(it.cfgs)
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
        leaf = Leaf()
        leaf.kind, leaf.name, leaf.ident = k, it.name, it.ident
        leaf.mod = modpath
        text = "".join(deindent_lines(src, it.first, it.last, 4 * depth))
        if not text.endswith("\n"):
            text += "\n"
        leaf.text = placeholder_rewrite(text, modpath)
        leaf.canon = None
        leaf.is_test = it.is_test
        leaf.conditional = any(is_conditional(c) for c in cfgs + it.cfgs)
        leaf.file = label
        leaf.line = it.first
        leaf.last = it.last
        out.leaves.append(leaf)


def canonicalize(root, leaves, tag):
    """Format all leaf texts in one file with the repo's rustfmt; fill `leaf.canon`."""
    if not leaves:
        return
    with tempfile.TemporaryDirectory(prefix="split-rs-") as d:
        path = os.path.join(d, tag + ".rs")
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write("\n".join(l.text for l in leaves))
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
        if len(fitems) != len(leaves):
            raise SplitError(
                "rustfmt changed the number of %s items (%d -> %d)" % (tag, len(leaves), len(fitems))
            )
        for leaf, it in zip(leaves, fitems):
            leaf.canon = fsrc.line_slice(it.first, it.last).rstrip() + "\n"


def module_path_of(rel):
    m = re.search(r"(?:^|/)src/(.+)\.rs$", rel)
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
    for j, a in enumerate(as_):
        if j in seen or not _compatible(bs[i], a, new_mods):
            continue
        seen.add(j)
        if j not in match or _augment(match[j], seen, bs, as_, match, new_mods):
            match[j] = i
            return True
    return False


def match_keyed(before, after, new_mods):
    """One-to-one pairing of before entries to after entries of the same key whose modules are `_compatible`.

    Both are lists of (module path, key). Returns (indexes of the unmatched before entries, of the unmatched
    after entries)."""
    groups = collections.defaultdict(lambda: ([], []))
    for n, (_mp, key) in enumerate(before):
        groups[key][0].append(n)
    for n, (_mp, key) in enumerate(after):
        groups[key][1].append(n)
    ub, ua = [], []
    for bi, ai in groups.values():
        bs = [before[n][0] for n in bi]
        as_ = [after[n][0] for n in ai]
        match = {}
        for i in range(len(bs)):
            _augment(i, set(), bs, as_, match, new_mods)
        matched_b = set(match.values())
        ub += [bi[i] for i in range(len(bs)) if i not in matched_b]
        ua += [ai[j] for j in range(len(as_)) if j not in match]
    return sorted(ub), sorted(ua)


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
            m = re.match(r"use (?:self::)?(\w+)::\*;$", u)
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
    pattern = re.compile(r"use (?:self::)?%s::\*;$" % re.escape(home[-1]))
    return any(pattern.match(u) for u in after.uses.get(parent, []))


def check_bare_uses(after, new_mods):
    """An item that moved into a new module is no longer where its callers' glob imports found it: a caller of the
    module it came from that neither defines nor imports the name may now resolve a same-named item `use super::*;`
    brings, and compile. So every such caller outside the item's file reaches it through a path or an import."""
    moved = collections.defaultdict(list)
    for l in after.leaves:
        if l.mod in new_mods and not l.is_test and l.kind in _MOVABLE and l.ident:
            moved[l.ident].append(l)
    if not moved:
        return []
    by_file = collections.defaultdict(list)
    for l in after.leaves:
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
    canonicalize(root, before.leaves, "before")
    canonicalize(root, after.leaves, "after")

    problems = []
    # 1-3: items and modules. An item is paired by its text and its module: the same module, or that module
    # with one module the split adds inserted (the rule the tests follow, below).
    new_mods = {mp for mp in after.mods if mp not in before.mods}
    ub, ua = match_keyed(
        [(l.mod, l.canon) for l in before.leaves], [(l.mod, l.canon) for l in after.leaves], new_mods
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
    problems += check_inner_attrs(before, after, new_mods)
    use_problems, admitted = check_uses(before, after, new_mods, getattr(args, "allow_use", False))
    problems += use_problems
    problems += check_bare_uses(after, new_mods)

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
        d = dests.setdefault(l.file, [0, 0])
        d[0] += 1
        d[1] += 1 if l.is_test else 0
    print("  items per file after (before: %d items in %s):" % (len(before.leaves), rel))
    for f, (n, t) in dests.items():
        print("    %s: %d items, %d tests%s" % (f, n, t, "  (kept in place)" if f == rel else ""))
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
    print(
        "verify ok %s: %d items identical, tests %d/%d (%s), base %s"
        % (rel, len(after.leaves), len(ta), len(tb), cargo_note, rev[:12])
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
    s.add_argument("--dry-run", action="store_true")
    s.set_defaults(fn=cmd_split)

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
