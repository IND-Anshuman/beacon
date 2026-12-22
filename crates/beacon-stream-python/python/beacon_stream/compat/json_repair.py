"""Mirror of the ``json_repair`` package's main entry points, built on :func:`repair_json`.

Migrate with one import change::

    from beacon_stream.compat.json_repair import repair_json, loads

Only ``return_objects`` and ``ensure_ascii`` are supported. Any other keyword
raises :class:`TypeError` naming it; nothing is ignored silently.
"""

from __future__ import annotations

import json
from typing import Any

from .._api import repair_json as _repair

__all__ = ["repair_json", "loads"]

_SUPPORTED = ("return_objects", "ensure_ascii")


def _reject(fn: str, kwargs: dict[str, Any], supported: tuple[str, ...]) -> None:
    if kwargs:
        names = ", ".join(sorted(kwargs))
        ok = ", ".join(supported) or "none"
        raise TypeError(f"{fn}() got unsupported keyword argument(s): {names} (supported: {ok})")


def repair_json(
    json_str: str,
    return_objects: bool = False,
    ensure_ascii: bool = False,
    **kwargs: Any,
) -> Any:
    """Repair ``json_str``; return a JSON string, or the object if ``return_objects``.

    Raises beacon's ``NoJSONFoundError`` (a ``MalformedOutputError``) when there is
    no JSON value to repair, instead of returning ``""``.
    """
    _reject("repair_json", kwargs, _SUPPORTED)
    value = _repair(json_str).value
    if return_objects:
        return value
    return json.dumps(value, ensure_ascii=bool(ensure_ascii))


def loads(json_str: str, **kwargs: Any) -> Any:
    """Repair ``json_str`` and return the Python object."""
    _reject("loads", kwargs, ())
    return _repair(json_str).value
