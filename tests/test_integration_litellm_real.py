"""LiteLLM adapter against litellm's own ModelResponse (offline, no key)."""

from __future__ import annotations

import os

import pytest

# Use litellm's bundled cost map instead of fetching one over the network.
os.environ.setdefault("LITELLM_LOCAL_MODEL_COST_MAP", "True")

pytest.importorskip("litellm")

import litellm  # noqa: E402

from beacon import SchemaValidationError  # noqa: E402
from beacon.integrations.litellm import (  # noqa: E402
    response_text,
    validated_completion,
    validated_tool_call,
)

SCHEMA = {"type": "object", "properties": {"intent": {"type": "string"}}, "required": ["intent"]}


def response_with(**message: object) -> litellm.ModelResponse:
    return litellm.ModelResponse(
        choices=[{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", **message}}]
    )


def _completion(response: litellm.ModelResponse):  # type: ignore[no-untyped-def]
    return lambda **_: response


def test_text_extraction_and_schema_validation() -> None:
    response = response_with(content='```json\n{"intent": "cancel"}\n```')
    assert response_text(response).startswith("```json")
    result = validated_completion(completion=_completion(response), model="m", messages=[], schema=SCHEMA)
    assert result == {"intent": "cancel"}


def test_tool_calls_are_read() -> None:
    response = response_with(
        content=None,
        tool_calls=[
            {"id": "c1", "type": "function", "function": {"name": "search", "arguments": '{"q": "rust"}'}},
            {"id": "c2", "type": "function", "function": {"name": "open", "arguments": '{"id": 3}'}},
        ],
    )
    assert validated_tool_call(response) == [
        {"name": "search", "arguments": {"q": "rust"}},
        {"name": "open", "arguments": {"id": 3}},
    ]


def test_schema_violation_carries_raw() -> None:
    response = response_with(content='{"other": 1}')
    with pytest.raises(SchemaValidationError) as exc:
        validated_completion(completion=_completion(response), model="m", messages=[], schema=SCHEMA)
    assert exc.value.raw == '{"other": 1}'
