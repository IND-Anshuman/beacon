"""The engine: thin, typed wrappers over the Rust core.

Every function here is pure: same arguments, same result (or the same
exception), on every machine.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Literal, TypedDict

from . import _native

__all__ = [
    "extract_json",
    "extract_json_detailed",
    "Extraction",
    "repair_json",
    "RepairResult",
    "Repair",
    "parse_partial",
    "PartialResult",
    "parse_tool_call",
    "parse_tool_calls",
    "ToolCall",
]

Select = Literal["first", "last", "largest", "only"]
Kind = Literal["auto", "any", "object", "array"]


def _require_str(value: object, name: str) -> None:
    if not isinstance(value, str):
        raise TypeError(f"{name} must be str, got {type(value).__name__}")


# ---------------------------------------------------------------- extract_json


@dataclass(frozen=True)
class Extraction:
    """Result of :func:`extract_json_detailed`.

    ``start``/``end`` are code-point offsets of the JSON text in the input;
    ``source`` is ``"whole"``, ``"fence"`` or ``"inline"``; ``candidates`` is
    how many JSON values of the requested kind were found.
    """

    value: Any
    start: int
    end: int
    source: str
    candidates: int


def extract_json(
    text: str,
    *,
    select: Select = "first",
    kind: Kind = "auto",
    required: bool = True,
) -> Any:
    """Extract a JSON object or array from LLM output.

    Handles markdown fences, preamble and trailing prose. Accepts strict JSON
    only; malformed JSON raises :class:`MalformedOutputError` with a position
    instead of being repaired.

    Args:
        text: Raw LLM output.
        select: Which value to return when there are several: ``"first"``,
            ``"last"``, ``"largest"`` or ``"only"`` (raise if more than one).
        kind: ``"auto"`` prefers objects and falls back to arrays (so citation
            markers like ``[1]`` are ignored when an object is present);
            ``"object"``, ``"array"`` or ``"any"``.
        required: If ``False``, return ``None`` instead of raising
            :class:`NoJSONFoundError` when there is no JSON at all.

    >>> extract_json('The user wants this: {"intent": "cancel"}')
    {'intent': 'cancel'}
    >>> extract_json('```json\\n{"intent": "cancel"}\\n```')
    {'intent': 'cancel'}
    """
    _require_str(text, "text")
    return _native.extract_json(text, select, kind, bool(required))


def extract_json_detailed(text: str, *, select: Select = "first", kind: Kind = "auto") -> Extraction:
    """Like :func:`extract_json`, but also report where the JSON was found."""
    _require_str(text, "text")
    d = _native.extract_json_detailed(text, select, kind)
    return Extraction(d["value"], d["start"], d["end"], d["source"], d["candidates"])


# ---------------------------------------------------------------- repair


@dataclass(frozen=True)
class Repair:
    """One change :func:`repair_json` made.

    ``at`` is the code-point offset in the input where the change applied.
    """

    kind: str
    at: int
    detail: str


@dataclass(frozen=True)
class RepairResult:
    """Result of :func:`repair_json`.

    ``repairs`` lists every change, in order; ``repaired`` is ``True`` when any
    were made; ``incomplete`` is ``True`` when the input ended before the JSON
    was complete (truncated output) and the repairer closed it.
    """

    value: Any
    repairs: tuple[Repair, ...]
    incomplete: bool

    @property
    def repaired(self) -> bool:
        return bool(self.repairs)


def repair_json(text: str) -> RepairResult:
    """Repair near-JSON that a model emitted, recording every change.

    Unlike :func:`extract_json` (strict, never repairs), this accepts trailing
    commas, single-quoted strings, unquoted keys, Python ``True``/``False``/
    ``None``, comments, ``NaN``/``Infinity`` (→ ``null``), smart quotes, literal
    control characters, a leading BOM, leading zeros and duplicate keys (last
    wins), and closes truncated output. Every change is listed in
    ``result.repairs``; nothing is changed silently.

    It is document-oriented: it repairs the JSON value at the start of the text.
    For JSON embedded in prose, call :func:`extract_json` first.

    Args:
        text: Raw, possibly-malformed model output.

    Raises:
        NoJSONFoundError: when there is no JSON value to repair.

    >>> r = repair_json('{"a": 1, "b": 2,}')
    >>> r.value
    {'a': 1, 'b': 2}
    >>> r.repairs
    (Repair(kind='trailing_comma', at=15, detail="removed ',' before '}'"),)
    >>> r.repaired
    True
    """
    _require_str(text, "text")
    d = _native.repair_json(text)
    repairs = tuple(Repair(r["kind"], r["at"], r["detail"]) for r in d["repairs"])
    return RepairResult(value=d["value"], repairs=repairs, incomplete=bool(d["incomplete"]))


# ---------------------------------------------------------------- partial / streaming


@dataclass(frozen=True)
class PartialResult:
    """Result of :func:`parse_partial`.

    ``value`` is the structure parsed so far (truncated containers and strings
    closed); ``complete`` is ``True`` when the input is already a whole JSON
    value; ``consumed`` is the number of code points consumed into ``value``.
    """

    value: Any
    complete: bool
    consumed: int
    #: JSON Pointers of the values that may still change as more text arrives:
    #: the open containers from the root down, then a cut-off string. Empty when
    #: ``complete``. Anything not listed is final.
    in_progress: tuple[str, ...] = ()


def parse_partial(text: str) -> PartialResult:
    """Parse an incomplete JSON prefix as it streams, into the best value so far.

    For a response that is still arriving, this returns the structure parsed so
    far with any open containers and strings closed, and reports whether the
    text is already a whole JSON value. It is strict JSON tolerant of one thing
    — truncation — and, unlike :func:`repair_json`, makes no other fix-ups and
    keeps no log. It never raises: text that is not JSON yields ``None`` with
    ``complete=False``.

    It is stateless: feed each growing buffer in again from the start. Feeding
    successive prefixes of a value converges to that value at the final prefix.

    Args:
        text: The bytes decoded so far (a prefix of a JSON value).

    >>> r = parse_partial('{"intent": "canc')
    >>> r.value
    {'intent': 'canc'}
    >>> r.complete
    False
    >>> parse_partial('{"ok": true}').complete
    True
    """
    _require_str(text, "text")
    d = _native.parse_partial(text)
    return PartialResult(
        value=d["value"], complete=bool(d["complete"]), consumed=d["consumed"], in_progress=tuple(d["in_progress"])
    )


# ---------------------------------------------------------------- tool calls


class ToolCall(TypedDict):
    name: str
    arguments: dict[str, Any]


def parse_tool_call(text: str) -> ToolCall:
    """Extract exactly one tool call.

    Supported formats (auto-detected, see ``docs/blocks_reference.md``):
    Hermes ``<tool_call>``, ``[TOOL_CALL]``, Mistral ``[TOOL_CALLS]``, Llama
    ``<|python_tag|>``, XML ``<invoke>``, OpenAI/Anthropic JSON shapes, and
    Python call syntax ``name(key=value)``.

    Raises :class:`NoToolCallFoundError` if there is none and
    :class:`MalformedOutputError` if there is more than one or it is broken.

    >>> parse_tool_call('Call: search(query="rust async", limit=5)')
    {'name': 'search', 'arguments': {'query': 'rust async', 'limit': 5}}
    """
    _require_str(text, "text")
    return _native.parse_tool_call(text, False)  # type: ignore[return-value]


def parse_tool_calls(text: str, *, include_format: bool = False) -> list[dict[str, Any]]:
    """Extract every tool call, in text order.

    With ``include_format=True`` each call also has a ``"format"`` key naming
    the detected format (``"hermes"``, ``"bracket"``, ``"mistral"``,
    ``"llama"``, ``"xml_invoke"``, ``"json"``, ``"python"``, ``"harmony"``,
    ``"deepseek"``, ``"kimi"`` or ``"glm"``).
    """
    _require_str(text, "text")
    return _native.parse_tool_calls(text, bool(include_format))
