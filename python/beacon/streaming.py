"""Streaming engines: incremental JSON, redaction and tool-call detection over
a stream of text chunks.

All three run in the Rust core and do work proportional to each new chunk, not
to everything received so far, so a long stream costs linear time.

* :class:`StreamParser` / :func:`stream_json` — after every chunk, ``complete``
  and ``consumed`` equal :func:`parse_partial` of the whole buffer, and the
  **newly-committed** top-level items (elements of a top-level array,
  ``(key, value)`` members of a top-level object, or a lone scalar at the end)
  are reported exactly once. An item is committed once a following item has
  started or the value is complete; :meth:`StreamParser.close` flushes the rest.
  **Chunk-boundary invariance**: the same bytes split into chunks *any* way
  yield the same committed items and the same final value (except for an
  object with a duplicate key, whose member commits with its value as of the
  next member's start).
* :class:`StreamRedactor` / :func:`stream_redact` — the concatenation of what it
  returns equals :func:`redact` of the whole text, for any chunking, so a secret
  is never emitted across a chunk boundary.
* :class:`StreamToolCalls` / :func:`stream_tool_calls` — each tool call is
  emitted once it has fully parsed, in text order.
* :class:`ToolCallAccumulator` — assembles tool calls from a provider's
  streaming events (OpenAI Chat Completions and Responses, Anthropic, Gemini).

:class:`StreamParser`, :class:`StreamToolCalls`, :class:`StreamUpdate`,
:class:`ToolCallAccumulator`, :func:`stream_json` and :func:`stream_tool_calls`
are defined by ``beacon-stream`` and re-exported here (they are the same
objects). :class:`StreamRedactor` belongs to ``llm-beacon``.

Everything here is deterministic — no clock, no model, no network.
"""

from __future__ import annotations

import operator
from typing import Any, Iterable, Iterator, Mapping, Optional

from beacon_stream import (
    StreamParser,
    StreamToolCalls,
    StreamUpdate,
    ToolCallAccumulator,
    stream_json,
    stream_tool_calls,
)

from . import _beacon_native as _native
from ._api import Policy, _redact_args, _require_str

__all__ = [
    "StreamUpdate",
    "StreamParser",
    "stream_json",
    "StreamRedactor",
    "stream_redact",
    "StreamToolCalls",
    "stream_tool_calls",
    "ToolCallAccumulator",
]

# ---------------------------------------------------------------- streaming redaction


class StreamRedactor:
    """Redact PII and secrets over a stream, never emitting a secret across a
    chunk boundary.

    Each :meth:`feed` returns the text that is now safe to emit (often ``""``):
    text is finalized in steps of about ``max_secret_len`` characters, keeping
    the last ``max_secret_len`` characters back so that a match still growing at
    the end is never cut. Call :meth:`close` to flush the tail.

    The guarantee: the concatenation of every :meth:`feed` / :meth:`close` return
    value equals :func:`redact` of the whole text — for *any* chunking — as long
    as no match is longer than ``max_secret_len`` characters (default 1024). A
    longer one (e.g. a large PEM block) is reliably redacted only if it arrives
    within one step, or at :meth:`close`. Options are validated when the
    redactor is created. Deterministic: same bytes, same output, regardless of
    split.
    """

    def __init__(
        self,
        *,
        policy: Policy = "default",
        exclude: Iterable[str] = (),
        patterns: Optional[Mapping[str, str]] = None,
        terms: Optional[Mapping[str, Iterable[str]]] = None,
        replacement: str = "[REDACTED:{label}]",
        max_secret_len: int = 1024,
    ) -> None:
        max_secret_len = operator.index(max_secret_len)
        if max_secret_len < 1:
            raise ValueError("max_secret_len must be >= 1")
        _require_str(replacement, "replacement")
        args = _redact_args(policy, exclude, patterns, terms)
        self._native = _native.RedactStream(*args, replacement, max_secret_len)

    def feed(self, chunk: str) -> str:
        """Append ``chunk``; return the newly safe-to-emit redacted text."""
        if self._native.closed:
            raise ValueError("cannot feed a closed StreamRedactor")
        if not isinstance(chunk, str):
            raise TypeError(f"chunk must be str, got {type(chunk).__name__}")
        return self._native.feed(chunk)

    def close(self) -> str:
        """Flush and redact the remaining tail. Idempotent."""
        return self._native.close()

    @property
    def closed(self) -> bool:
        return bool(self._native.closed)

    def __repr__(self) -> str:
        n = self._native
        return f"StreamRedactor(buffered={n.buffered_chars}, finalized={n.finalized_chars}, closed={self.closed})"


def stream_redact(chunks: Iterable[str], **kwargs: Any) -> Iterator[str]:
    """Redact a stream of text chunks, yielding safe-to-emit redacted text.

    A convenience over :class:`StreamRedactor`; keyword arguments are passed
    through (``policy``, ``replacement``, ``max_secret_len``, …). The
    concatenation of what it yields equals :func:`redact` of the whole input.

    >>> "".join(stream_redact(["my email is al", "ice@example.com now"]))
    'my email is [REDACTED:email] now'
    """
    redactor = StreamRedactor(**kwargs)
    for chunk in chunks:
        piece = redactor.feed(chunk)
        if piece:
            yield piece
    tail = redactor.close()
    if tail:
        yield tail
