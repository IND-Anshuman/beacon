"""Gemini adapter against google-genai's own response types (offline, no key)."""

from __future__ import annotations

import pytest

pytest.importorskip("google.genai")

from google.genai import types  # noqa: E402

from beacon import SchemaValidationError  # noqa: E402
from beacon.integrations.gemini_sdk import (  # noqa: E402
    response_text,
    validated_completion,
    validated_tool_call,
)

SCHEMA = {"type": "object", "properties": {"intent": {"type": "string"}}, "required": ["intent"]}


def response_of(*parts: types.Part) -> types.GenerateContentResponse:
    return types.GenerateContentResponse(
        candidates=[types.Candidate(content=types.Content(role="model", parts=list(parts)))]
    )


class _Models:
    def __init__(self, response: types.GenerateContentResponse) -> None:
        self.response = response

    def generate_content(self, **_: object) -> types.GenerateContentResponse:
        return self.response


class _Client:
    def __init__(self, response: types.GenerateContentResponse) -> None:
        self.models = _Models(response)


def test_text_extraction_and_schema_validation() -> None:
    response = response_of(types.Part(text="Here: "), types.Part(text='```json\n{"intent": "cancel"}\n```'))
    assert response_text(response).startswith("Here: ")
    result = validated_completion(_Client(response), model="m", contents="hi", schema=SCHEMA)
    assert result == {"intent": "cancel"}


def test_function_call_parts_are_read() -> None:
    response = response_of(
        types.Part(function_call=types.FunctionCall(name="search", args={"q": "rust"})),
        types.Part(function_call=types.FunctionCall(name="open", args={"id": 3})),
    )
    assert validated_tool_call(response) == [
        {"name": "search", "arguments": {"q": "rust"}},
        {"name": "open", "arguments": {"id": 3}},
    ]


def test_schema_violation_carries_raw() -> None:
    client = _Client(response_of(types.Part(text='{"other": 1}')))
    with pytest.raises(SchemaValidationError) as exc:
        validated_completion(client, model="m", contents="hi", schema=SCHEMA)
    assert exc.value.raw == '{"other": 1}'
