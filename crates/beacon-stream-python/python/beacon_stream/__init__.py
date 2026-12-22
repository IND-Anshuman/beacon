"""beacon-stream: the streaming JSON and tool-call engine behind llm-beacon.

Extract, repair and incrementally parse JSON and tool calls from LLM output.
Every function is pure and deterministic. The block library (schema validation,
redaction, templates, ...) lives in ``llm-beacon``.
"""

from __future__ import annotations

from . import _native
from ._api import (
    Extraction,
    PartialResult,
    Repair,
    RepairResult,
    ToolCall,
    extract_json,
    extract_json_detailed,
    parse_partial,
    parse_tool_call,
    parse_tool_calls,
    repair_json,
)
from .errors import BeaconError, MalformedOutputError, NoJSONFoundError, NoToolCallFoundError
from .streaming import (
    StreamParser,
    StreamToolCalls,
    StreamUpdate,
    ToolCallAccumulator,
    stream_json,
    stream_tool_calls,
)

__version__: str = _native.VERSION

__all__ = [
    "BeaconError",
    "Extraction",
    "MalformedOutputError",
    "NoJSONFoundError",
    "NoToolCallFoundError",
    "PartialResult",
    "Repair",
    "RepairResult",
    "StreamParser",
    "StreamToolCalls",
    "StreamUpdate",
    "ToolCall",
    "ToolCallAccumulator",
    "__version__",
    "extract_json",
    "extract_json_detailed",
    "parse_partial",
    "parse_tool_call",
    "parse_tool_calls",
    "repair_json",
    "stream_json",
    "stream_tool_calls",
]
