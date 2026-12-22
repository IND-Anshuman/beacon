"""Mirror of the ``partial-json-parser`` package, built on :func:`parse_partial`.

Migrate with one import change::

    from beacon_stream.compat.partial_json import loads, Allow

An incomplete value whose type is not enabled in ``allow`` is dropped (the
incomplete trailing value is removed), as in the original. Invalid input
raises :class:`MalformedOutputError` (a ``ValueError``).
"""

from __future__ import annotations

import re
from enum import IntFlag
from typing import Any

from .._api import parse_partial
from ..errors import MalformedOutputError

__all__ = ["Allow", "loads", "parse", "MalformedOutputError"]


class Allow(IntFlag):
    """Which incomplete value types may appear in the result (same bits as partial-json-parser)."""

    STR = 0x1
    NUM = 0x2
    ARR = 0x4
    OBJ = 0x8
    NULL = 0x10
    BOOL = 0x20
    NAN = 0x40
    INFINITY = 0x80
    _INFINITY = 0x100
    INF = INFINITY | _INFINITY
    SPECIAL = NULL | BOOL | INF | NAN
    ATOM = STR | NUM | SPECIAL
    COLLECTION = ARR | OBJ
    ALL = ATOM | COLLECTION


_TOKEN = re.compile(r"[A-Za-z0-9+\-.]+$")
_LITERALS = {"true", "false", "null"}


def _cut_offset(text: str, allow: int) -> int | None:
    """Offset where the trailing incomplete value of a disallowed type starts, or None."""
    stack: list[tuple[str, int]] = []
    in_str = False
    esc = False
    str_start = 0
    str_is_key = False
    expect_key: list[bool] = []
    for i, ch in enumerate(text):
        if in_str:
            if esc:
                esc = False
            elif ch == "\\":
                esc = True
            elif ch == '"':
                in_str = False
            continue
        if ch == '"':
            in_str, str_start = True, i
            str_is_key = bool(stack) and stack[-1][0] == "{" and expect_key[-1]
        elif ch in "{[":
            stack.append((ch, i))
            expect_key.append(ch == "{")
        elif ch in "}]":
            if stack:
                stack.pop()
                expect_key.pop()
        elif ch == ":" and stack and stack[-1][0] == "{":
            expect_key[-1] = False
        elif ch == "," and stack and stack[-1][0] == "{":
            expect_key[-1] = True

    cuts: list[int] = []
    for ch, start in stack:
        needed = Allow.OBJ if ch == "{" else Allow.ARR
        if not allow & needed:
            cuts.append(start)
    if in_str:
        if not str_is_key and not allow & Allow.STR:
            cuts.append(str_start)
    elif stack:
        m = _TOKEN.search(text)
        if m:
            tok = m.group(0)
            if tok in _LITERALS:
                pass
            elif tok[0].isdigit() or tok[0] == "-":
                if not allow & Allow.NUM:
                    cuts.append(m.start())
            elif tok[0] in "tf":
                if not allow & Allow.BOOL:
                    cuts.append(m.start())
            elif tok[0] == "n":
                if not allow & Allow.NULL:
                    cuts.append(m.start())
    return min(cuts) if cuts else None


def _drop_dangling(text: str) -> str:
    """Remove a trailing comma, or a key left without its value, after a cut."""
    text = text.rstrip()
    while text.endswith((",", ":")):
        if text.endswith(","):
            text = text[:-1].rstrip()
            continue
        text = text[:-1].rstrip()
        if text.endswith('"'):
            j = len(text) - 2
            while j >= 0:
                if text[j] == '"':
                    k, n = j - 1, 0
                    while k >= 0 and text[k] == "\\":
                        n, k = n + 1, k - 1
                    if n % 2 == 0:
                        break
                j -= 1
            text = text[: max(j, 0)].rstrip()
    return text


def loads(s: str, allow: int = Allow.ALL, *, allow_partial: int | None = None) -> Any:
    """Parse a JSON prefix, dropping incomplete values whose type is not in ``allow``.

    ``allow_partial`` is accepted as an alias of ``allow``.

    >>> loads('{"a": 1, "b": "xy', Allow.ALL - Allow.STR)
    {'a': 1}
    """
    if not isinstance(s, str):
        raise TypeError(f"s must be str, got {type(s).__name__}")
    if allow_partial is not None:
        allow = allow_partial
    allow = int(allow)
    result = parse_partial(s)
    if result.complete:
        return result.value
    cut = _cut_offset(s, allow)
    if cut is not None:
        s = _drop_dangling(s[:cut])
        if not s:
            raise MalformedOutputError(
                "incomplete JSON: nothing is parseable with the given allow flags",
                code="compat.partial_json.nothing_allowed",
                position=cut,
            )
        result = parse_partial(s)
        if result.complete:
            return result.value
    if result.value is None:
        raise MalformedOutputError(
            "invalid or empty JSON: no value could be parsed",
            code="compat.partial_json.invalid",
            position=0,
        )
    return result.value


def parse(s: str, allow: int = Allow.ALL, *, allow_partial: int | None = None) -> Any:
    """Alias of :func:`loads` (``partial_json_parser.parse_json`` is the original name)."""
    return loads(s, allow, allow_partial=allow_partial)
