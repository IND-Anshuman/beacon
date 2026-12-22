"""beacon — deterministic, tested building blocks for AI pipelines.

Every block is a pure function: same input → same output, every time, on
every machine. See ``docs/determinism_guarantees.md`` for the contract.
"""

from __future__ import annotations

import importlib as _importlib
from typing import TYPE_CHECKING, Any

import beacon_stream as _beacon_stream

from . import _beacon_native

# The engine (JSON, tool calls, streams) lives in beacon-stream, pinned to this
# exact version. A mismatched pair must fail loudly at import, not misbehave.
if _beacon_stream.__version__ != _beacon_native.VERSION:
    raise ImportError(
        f"llm-beacon {_beacon_native.VERSION} requires beacon-stream {_beacon_native.VERSION} exactly, "
        f"found {_beacon_stream.__version__}; reinstall with pip install llm-beacon=={_beacon_native.VERSION}"
    )

from ._api import (
    Citation,
    Extraction,
    InjectionFinding,
    PartialResult,
    PIIFinding,
    Repair,
    RepairResult,
    Schema,
    SchemaViolation,
    ToolCall,
    cache_key,
    detect_injection,
    detect_pii,
    extract_citations,
    extract_json,
    extract_json_detailed,
    hash_content,
    normalize,
    parse_partial,
    parse_tool_call,
    parse_tool_calls,
    redact,
    repair_json,
    scan_arguments,
    schema_errors,
    template,
    template_variables,
    validate_schema,
)
from ._blocks import Block, Pipeline, PipelineResult, StepRecord
from ._schema import schema_from_model, schema_instructions, validate_model
from .errors import (
    BeaconError,
    ExtraVariableError,
    MalformedOutputError,
    MissingVariableError,
    NoJSONFoundError,
    NoToolCallFoundError,
    SchemaError,
    SchemaValidationError,
    SnapshotMismatchError,
    TemplateError,
    TemplateSyntaxError,
    explain_code,
)
from .streaming import (
    StreamParser,
    StreamRedactor,
    StreamToolCalls,
    StreamUpdate,
    ToolCallAccumulator,
    stream_json,
    stream_redact,
    stream_tool_calls,
)

if TYPE_CHECKING:  # static analysis sees the names; runtime loads them lazily
    from . import aio, retry
    from .ledger import Ledger, LedgerRecord, RecordedResult, VerifyReport, verify
    from .retry import RetryAction, RetryDecision, RetryPolicy, RetryReason

# Optional submodules load on first use (PEP 562) so `import beacon` stays fast.
_LAZY_MODULES = ("aio", "ledger", "retry", "snapshots", "replay", "integrations")
_LAZY_NAMES = {
    "Ledger": "ledger",
    "LedgerRecord": "ledger",
    "RecordedResult": "ledger",
    "VerifyReport": "ledger",
    "verify": "ledger",
    "RetryAction": "retry",
    "RetryDecision": "retry",
    "RetryPolicy": "retry",
    "RetryReason": "retry",
}


def __getattr__(name: str) -> Any:
    if name in _LAZY_MODULES:
        value: Any = _importlib.import_module(f".{name}", __name__)
    elif name in _LAZY_NAMES:
        value = getattr(_importlib.import_module(f".{_LAZY_NAMES[name]}", __name__), name)
    else:
        raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
    globals()[name] = value
    return value


def __dir__() -> list[str]:
    return sorted({*globals(), "aio", "ledger", "retry", *_LAZY_NAMES})


__version__: str = _beacon_native.VERSION

#: Unicode version of the normalization tables used by :func:`normalize`.
UNICODE_VERSION: str = _beacon_native.unicode_version()

__all__ = [
    # blocks
    "template",
    "template_variables",
    "extract_json",
    "extract_json_detailed",
    "repair_json",
    "parse_partial",
    "parse_tool_call",
    "parse_tool_calls",
    "Schema",
    "validate_schema",
    "schema_errors",
    "schema_instructions",
    "schema_from_model",
    "validate_model",
    "normalize",
    "hash_content",
    "cache_key",
    "redact",
    "detect_pii",
    "extract_citations",
    "detect_injection",
    "scan_arguments",
    "retry",
    "aio",
    # result types
    "Extraction",
    "RepairResult",
    "Repair",
    "PartialResult",
    "ToolCall",
    "SchemaViolation",
    "PIIFinding",
    "Citation",
    "InjectionFinding",
    "RetryAction",
    "RetryDecision",
    "RetryPolicy",
    "RetryReason",
    # composition
    "Block",
    "Pipeline",
    "PipelineResult",
    "StepRecord",
    # provenance ledger
    "Ledger",
    "LedgerRecord",
    "RecordedResult",
    "VerifyReport",
    "verify",
    # streaming
    "StreamParser",
    "StreamUpdate",
    "stream_json",
    "StreamRedactor",
    "stream_redact",
    "StreamToolCalls",
    "stream_tool_calls",
    "ToolCallAccumulator",
    # errors
    "BeaconError",
    "MalformedOutputError",
    "NoJSONFoundError",
    "NoToolCallFoundError",
    "SchemaValidationError",
    "SchemaError",
    "TemplateError",
    "TemplateSyntaxError",
    "MissingVariableError",
    "ExtraVariableError",
    "SnapshotMismatchError",
    "explain_code",
    "__version__",
    "UNICODE_VERSION",
]
