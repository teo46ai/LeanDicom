#!/usr/bin/env python3
"""SPDX license expressions as Cargo writes them (standard library only).

    alternatives("MIT OR Apache-2.0")           -> [("MIT",), ("Apache-2.0",)]
    alternatives("(MIT OR Apache-2.0) AND Zlib") -> [("MIT", "Zlib"), ("Apache-2.0", "Zlib")]
    alternatives("MIT/Apache-2.0")              -> [("MIT",), ("Apache-2.0",)]   (Cargo's old spelling of OR)

OR gives the licensee a choice, AND obliges to all its parts, WITH binds an exception to one license
and the pair is one term ("Apache-2.0 WITH LLVM-exception"). Operators are upper case only; a lower
case "or" is refused rather than guessed. Nothing here decides whether a license is acceptable.
"""
import re

TOKEN = re.compile(r"\s*(\(|\)|/|[A-Za-z0-9][A-Za-z0-9.\-]*\+?)")
OPERATORS = {"AND", "OR", "WITH"}
LIMIT = 64  # alternatives; an expression that expands past this is refused


class ExpressionError(ValueError):
    pass


def tokens(text):
    out, pos = [], 0
    text = text.strip()
    while pos < len(text):
        m = TOKEN.match(text, pos)
        if not m:
            raise ExpressionError(f"unexpected text at {pos}: {text[pos:pos + 12]!r}")
        out.append(m[1])
        pos = m.end()
    if not out:
        raise ExpressionError("empty expression")
    return out


class _Parser:
    def __init__(self, toks):
        self.toks, self.i = toks, 0

    def peek(self):
        return self.toks[self.i] if self.i < len(self.toks) else None

    def take(self):
        t = self.peek()
        self.i += 1
        return t

    def name(self):
        t = self.take()
        if t is None or t in OPERATORS or t in "()/" or t.upper() in OPERATORS:
            raise ExpressionError(f"license name expected, found {t!r}")
        return t

    def simple(self):
        if self.peek() == "(":
            self.take()
            alts = self.either()
            if self.take() != ")":
                raise ExpressionError("missing )")
            if self.peek() == "WITH":
                raise ExpressionError("WITH after a group")
            return alts
        term = self.name()
        if self.peek() == "WITH":
            self.take()
            term = f"{term} WITH {self.name()}"
        return [(term,)]

    def both(self):
        alts = self.simple()
        while self.peek() == "AND":
            self.take()
            right = self.simple()
            alts = [tuple(dict.fromkeys(a + b)) for a in alts for b in right]
            if len(alts) > LIMIT:
                raise ExpressionError("too many alternatives")
        return alts

    def either(self):
        alts = self.both()
        while self.peek() in ("OR", "/"):
            self.take()
            alts = alts + self.both()
            if len(alts) > LIMIT:
                raise ExpressionError("too many alternatives")
        return alts


def alternatives(expression):
    """Every way to satisfy the expression: a list of tuples of terms, in the written order."""
    p = _Parser(tokens(expression))
    alts = p.either()
    if p.peek() is not None:
        raise ExpressionError(f"unexpected {p.peek()!r}")
    seen, out = set(), []
    for a in alts:
        key = frozenset(a)
        if key not in seen:
            seen.add(key)
            out.append(a)
    return out


def terms(expression):
    """Every license term the expression names, in the written order."""
    return list(dict.fromkeys(t for a in alternatives(expression) for t in a))


def choose(expression, allowed):
    """The alternative to use: all of its terms are in `allowed`, and it ranks first by the order of
    `allowed` (fewest terms first, then the earliest names). None if no alternative qualifies."""
    rank = {name: i for i, name in enumerate(allowed)}
    fit = [a for a in alternatives(expression) if all(t in rank for t in a)]
    if not fit:
        return None
    return list(min(fit, key=lambda a: (len(a), sorted(rank[t] for t in a))))
