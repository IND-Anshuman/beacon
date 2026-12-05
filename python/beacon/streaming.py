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

Everything here is deterministic — no clock, no model, no network.
"""

from __future__ import annotations

import dataclasses
import operator
from typing import Any, Iterable, Iterator, Mapping, Optional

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
]

_UNSET: Any = object()


@dataclasses.dataclass(frozen=True)
class StreamUpdate:
    """The state after feeding one chunk (or closing).

    ``value`` is the best value so far (open containers/strings closed);
    ``complete`` is whether the buffer is a whole JSON value; ``consumed`` is the
    code points parsed into ``value``; ``committed`` are the top-level items that
    settled *in this update* (array elements, object ``(key, value)`` members, or
    a final scalar) — each is yielded exactly once, in order.

    ``value`` is computed when first read (it is :func:`parse_partial` of the
    buffer at this update), so streaming only the ``committed`` items never pays
    for rebuilding the whole value on every chunk.
    """

    value: Any
    complete: bool
    consumed: int
    committed: tuple[Any, ...] = dataclasses.field(default_factory=tuple)

    @classmethod
    def _lazy(
        cls, source: Any, buffered: int, complete: bool, consumed: int, committed: tuple[Any, ...]
    ) -> StreamUpdate:
        update = object.__new__(cls)
        update.__dict__.update(
            _source=source, _buffered=buffered, complete=complete, consumed=consumed, committed=committed
        )
        return update

    def __reduce__(self) -> tuple[Any, ...]:
        return (StreamUpdate, (self.value, self.complete, self.consumed, self.committed))


def _get_value(self: StreamUpdate) -> Any:
    d = self.__dict__
    if "_value" not in d:
        d["_value"] = d.pop("_source").value_at(d.pop("_buffered"))
    return d["_value"]


def _set_value(self: StreamUpdate, value: Any) -> None:
    self.__dict__["_value"] = value


# ``value`` stays a dataclass field (fields(), replace(), eq, hash and repr all
# see it) but is read through a property so it can be materialized lazily.
StreamUpdate.value = property(_get_value, _set_value, doc="The best value so far.")  # type: ignore[assignment]


class StreamParser:
    """Feed chunks with :meth:`feed`; read :attr:`value` / :attr:`complete`;
    collect settled items from each update's ``committed`` (or iterate
    :func:`stream_json`). Call :meth:`close` when the stream ends to flush the
    final, undelimited item (a bare scalar, or a truncated container's tail).
    """

    def __init__(self) -> None:
        self._native = _native.JsonStream()
        self._last: StreamUpdate | None = None

    def feed(self, chunk: str) -> StreamUpdate:
        """Append ``chunk`` and return the resulting :class:`StreamUpdate`."""
        if self._native.closed:
            raise ValueError("cannot feed a closed StreamParser")
        if not isinstance(chunk, str):
            raise TypeError(f"chunk must be str, got {type(chunk).__name__}")
        return self._update(self._native.feed(chunk))

    def close(self) -> StreamUpdate:
        """Mark the stream ended and flush any remaining settled items.

        Idempotent: closing again yields an update with no new ``committed``.
        """
        return self._update(self._native.close())

    def _update(self, state: tuple[bool, int, list[Any], int]) -> StreamUpdate:
        complete, consumed, committed, buffered = state
        self._last = StreamUpdate._lazy(self._native, buffered, complete, consumed, tuple(committed))
        return self._last

    @property
    def value(self) -> Any:
        return self._last.value if self._last is not None else None

    @property
    def complete(self) -> bool:
        return self._last.complete if self._last is not None else False

    @property
    def consumed(self) -> int:
        return self._last.consumed if self._last is not None else 0

    @property
    def closed(self) -> bool:
        return bool(self._native.closed)

    def __repr__(self) -> str:
        n = self._native
        return f"StreamParser(buffered={n.buffered_chars}, emitted={n.emitted}, closed={self.closed})"


def stream_json(chunks: Iterable[str]) -> Iterator[Any]:
    """Yield each committed top-level item from an iterable of text chunks.

    A convenience over :class:`StreamParser` for the common "iterate results as
    they arrive" pattern — a model streaming a JSON array yields each element the
    moment it settles. Order is preserved and each item is yielded once.

    >>> list(stream_json(['[1, 2', '3, 4', '5]']))
    [1, 23, 45]
    """
    parser = StreamParser()
    for chunk in chunks:
        yield from parser.feed(chunk).committed
    yield from parser.close().committed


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


# ---------------------------------------------------------------- streaming tool calls


class StreamToolCalls:
    """Detect tool calls over a stream, emitting each as it completes.

    Across every format beacon recognizes (Hermes, OpenAI/Anthropic JSON,
    Mistral, Llama, XML, python call syntax), a call is emitted only once it has
    fully parsed, in text order, so a call split across chunks is never emitted
    half-formed. The buffer is re-read with :func:`parse_tool_calls` only when a
    chunk contains a character that can close a call (``)``, ``}``, ``]`` or
    ``>``), and always at :meth:`close`; while the buffer ends in an incomplete
    or malformed call (:func:`parse_tool_calls` is all-or-nothing), nothing new
    is emitted and the call is released once it completes.

    The collected result equals :func:`parse_tool_calls` of the whole text, in
    order, for any chunking — provided the whole text parses cleanly and uses a
    single tool-call format, as a real model stream does
    (:func:`parse_tool_calls` detects one format per text). Deterministic.
    """

    def __init__(self, *, include_format: bool = False) -> None:
        self._native = _native.ToolCallStream(bool(include_format))

    def feed(self, chunk: str) -> list[dict[str, Any]]:
        """Append ``chunk``; return the tool calls that are now complete."""
        if self._native.closed:
            raise ValueError("cannot feed a closed StreamToolCalls")
        if not isinstance(chunk, str):
            raise TypeError(f"chunk must be str, got {type(chunk).__name__}")
        return self._native.feed(chunk)

    def close(self) -> list[dict[str, Any]]:
        """Flush any final complete calls. Idempotent."""
        return self._native.close()

    @property
    def closed(self) -> bool:
        return bool(self._native.closed)

    def __repr__(self) -> str:
        n = self._native
        return f"StreamToolCalls(buffered={n.buffered_chars}, emitted={n.emitted}, closed={self.closed})"


def stream_tool_calls(chunks: Iterable[str], *, include_format: bool = False) -> Iterator[dict[str, Any]]:
    """Yield each tool call from a stream of text chunks, as it completes.

    A convenience over :class:`StreamToolCalls`; the yielded calls equal
    :func:`parse_tool_calls` of the whole text, in order, for any chunking.

    >>> list(stream_tool_calls(['search(query=', '"rust")']))
    [{'name': 'search', 'arguments': {'query': 'rust'}}]
    """
    detector = StreamToolCalls(include_format=include_format)
    for chunk in chunks:
        yield from detector.feed(chunk)
    yield from detector.close()
