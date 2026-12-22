"""Exception hierarchy for beacon-stream.

Every exception carries a stable ``code`` (e.g. ``"json.unexpected_end"``).
Codes, classes and message text are part of beacon's compatibility contract:
they do not change in patch releases.

::

    BeaconError
    └── MalformedOutputError (ValueError)
        ├── NoJSONFoundError
        └── NoToolCallFoundError

``llm-beacon`` extends this hierarchy with the schema, template and snapshot
errors, and supplies the long-form guidance text used by
:meth:`BeaconError.explain` by setting ``_guidance_for``.
"""

from __future__ import annotations

from typing import Any, Callable, Optional

__all__ = [
    "BeaconError",
    "MalformedOutputError",
    "NoJSONFoundError",
    "NoToolCallFoundError",
]

# Set by ``llm-beacon`` to a ``code -> (cause, fix) | None`` lookup. Unset here,
# so ``explain()`` then shows the message and context only.
_guidance_for: Optional[Callable[[str], Optional[tuple[str, str]]]] = None


class BeaconError(Exception):
    """Base class for every error raised by beacon."""

    default_code = "beacon.error"

    def __init__(self, message: str, *, code: Optional[str] = None) -> None:
        super().__init__(message)
        self.message = message
        self.code = code or self.default_code

    def _state(self) -> dict[str, Any]:
        return {"code": self.code}

    def __reduce__(self) -> Any:
        # Keep keyword-only attributes when pickled (e.g. across processes).
        return (_rebuild, (type(self), self.message, self._state()))

    def __str__(self) -> str:
        return self.message

    def _context_lines(self) -> list[str]:
        """Deterministic, human context derived from this error's fields."""
        return []

    def details(self) -> dict[str, Any]:
        """A structured, JSON-friendly view of this error.

        Deterministic: the same error always yields the same dict. Handy for
        logging the error as data or returning it over an API, without parsing
        the message string.
        """
        out: dict[str, Any] = {"code": self.code, "message": self.message}
        for key, value in self._state().items():
            if key == "code" or value is None:
                continue
            out[key] = list(value) if isinstance(value, tuple) else value
        return out

    def explain(self) -> str:
        """A long-form, human explanation: what the error is, its likely cause,
        the fix, and any position/field context.

        Deterministic and side-effect-free — no colour, clock or environment.
        The short :attr:`message` and :attr:`code` are the stable contract; this
        is extra, opt-in detail that a patch release may improve.
        """
        lines = [f"[{self.code}] {self.message}"]
        guidance = _guidance_for(self.code) if _guidance_for is not None else None
        if guidance is not None:
            cause, fix = guidance
            lines += ["", f"Cause: {cause}", f"Fix:   {fix}"]
        context = self._context_lines()
        if context:
            lines.append("")
            lines += context
        return "\n".join(lines)


def _rebuild(cls: type, message: str, state: dict[str, Any]) -> BeaconError:
    return cls(message, **state)


class MalformedOutputError(BeaconError, ValueError):
    """LLM output could not be parsed.

    Attributes:
        position: code-point offset of the problem in the input text, if known.
        line, column: 1-based line and column of ``position``.
        raw: the raw LLM output, attached by integrations for debugging.
    """

    default_code = "malformed_output"

    def __init__(
        self,
        message: str,
        *,
        code: Optional[str] = None,
        position: Optional[int] = None,
        line: Optional[int] = None,
        column: Optional[int] = None,
        raw: Optional[str] = None,
    ) -> None:
        super().__init__(message, code=code)
        self.position = position
        self.line = line
        self.column = column
        self.raw = raw

    def _state(self) -> dict[str, Any]:
        return {
            "code": self.code,
            "position": self.position,
            "line": self.line,
            "column": self.column,
            "raw": self.raw,
        }

    def _context_lines(self) -> list[str]:
        out: list[str] = []
        if self.position is not None:
            where = f"offset {self.position}"
            if self.line is not None and self.column is not None:
                where = f"line {self.line}, column {self.column} ({where})"
            out.append(f"Where: {where} in the input.")
        if self.raw is not None:
            out.append("The raw model output is on the .raw attribute.")
        return out


class NoJSONFoundError(MalformedOutputError):
    """The text contains no JSON object or array."""

    default_code = "json.not_found"


class NoToolCallFoundError(MalformedOutputError):
    """The text contains no tool call."""

    default_code = "tool_call.not_found"
