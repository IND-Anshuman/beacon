"""Anthropic adapter against the SDK's own response types (offline, no key)."""

from __future__ import annotations

import pytest

pytest.importorskip("anthropic")

from anthropic.types import Message, TextBlock, ToolUseBlock, Usage  # noqa: E402

from beacon import SchemaValidationError  # noqa: E402
from beacon.integrations.anthropic_sdk import (  # noqa: E402
    response_text,
    validated_completion,
    validated_tool_call,
)

SCHEMA = {"type": "object", "properties": {"intent": {"type": "string"}}, "required": ["intent"]}


def message(*content: object) -> Message:
    return Message(
        id="msg_1",
        type="message",
        role="assistant",
        model="claude-test",
        content=list(content),  # type: ignore[arg-type]
        stop_reason="end_turn",
        stop_sequence=None,
        usage=Usage(input_tokens=1, output_tokens=1),
    )


class _Messages:
    def __init__(self, response: Message) -> None:
        self.response = response

    def create(self, **_: object) -> Message:
        return self.response


class _Client:
    def __init__(self, response: Message) -> None:
        self.messages = _Messages(response)


def text(value: str) -> TextBlock:
    return TextBlock(type="text", text=value)


def test_text_extraction_and_schema_validation() -> None:
    response = message(text("Here: "), text('```json\n{"intent": "cancel"}\n```'))
    assert response_text(response).startswith("Here: ")
    result = validated_completion(_Client(response), model="m", messages=[], schema=SCHEMA)
    assert result == {"intent": "cancel"}


def test_tool_use_blocks_are_read() -> None:
    response = message(
        ToolUseBlock(type="tool_use", id="tu_1", name="search", input={"q": "rust"}),
        ToolUseBlock(type="tool_use", id="tu_2", name="open", input={"id": 3}),
    )
    assert validated_tool_call(response) == [
        {"name": "search", "arguments": {"q": "rust"}},
        {"name": "open", "arguments": {"id": 3}},
    ]


def test_schema_violation_carries_raw() -> None:
    client = _Client(message(text('{"other": 1}')))
    with pytest.raises(SchemaValidationError) as exc:
        validated_completion(client, model="m", messages=[], schema=SCHEMA)
    assert exc.value.raw == '{"other": 1}'
