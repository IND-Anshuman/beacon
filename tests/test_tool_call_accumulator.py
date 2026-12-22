"""ToolCallAccumulator: provider streaming events in, complete tool calls out.

The recorded event sequences live in ``tests/fixtures/provider_streams`` (one
event per line) and are shared with the Rust core tests.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

import beacon
import beacon_stream
from beacon import MalformedOutputError, ToolCallAccumulator

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "provider_streams"


def _events(name: str) -> list[dict[str, Any]]:
    lines = (FIXTURES / f"{name}.jsonl").read_text(encoding="utf-8").splitlines()
    return [json.loads(line) for line in lines if line.strip()]


def _run(provider: str, events: list[dict[str, Any]]) -> tuple[list[list[dict[str, Any]]], list[dict[str, Any]]]:
    acc = ToolCallAccumulator(provider)
    steps = [acc.push(e) for e in events]
    return steps, acc.finish()


def _completions(steps: list[list[dict[str, Any]]]) -> list[tuple[int, list[dict[str, Any]]]]:
    return [(i, s) for i, s in enumerate(steps) if s]


def test_is_one_class() -> None:
    assert beacon.ToolCallAccumulator is beacon_stream.ToolCallAccumulator


def test_openai_chat_completions() -> None:
    steps, rest = _run("openai", _events("openai"))
    assert _completions(steps) == [
        (6, [{"id": "call_7Rk2pQ", "name": "get_weather",
              "arguments": {"location": "Paris, France", "unit": "celsius"}, "index": 0}]),
        (9, [{"id": "call_9Qm4tZ", "name": "get_local_time", "arguments": {"timezone": "Europe/Paris"}, "index": 1}]),
    ]
    assert rest == []


def test_openai_responses() -> None:
    steps, rest = _run("openai_responses", _events("openai_responses"))
    done = _completions(steps)
    assert [i for i, _ in done] == [6, 11]
    assert done[1][1] == [{
        "id": "call_Pq34Cd",
        "name": "send_email",
        "arguments": {"to": ["bob@example.com"], "subject": "Trip", "urgent": False, "copies": 2},
        "index": 1,
    }]
    assert rest == []


def test_anthropic_partial_and_complete() -> None:
    acc = ToolCallAccumulator("anthropic")
    events = _events("anthropic")
    for e in events[:9]:
        assert acc.push(e) == []
    assert acc.partial() == [{
        "id": "toolu_01T1x1fJ34qAmk2tNTrN7Up6",
        "name": "get_weather",
        "arguments": {"location": "San Francisco, CA", "unit": "fah"},
        "index": 1,
        "complete": False,
    }]
    got = [c for e in events[9:] for c in acc.push(e)] + acc.finish()
    assert [(c["name"], c["arguments"], c["index"]) for c in got] == [
        ("get_weather", {"location": "San Francisco, CA", "unit": "fahrenheit"}, 1),
        ("get_local_time", {}, 2),
    ]
    assert all(p["complete"] for p in acc.partial())


def test_gemini() -> None:
    steps, rest = _run("gemini", _events("gemini"))
    assert [c["index"] for s in steps for c in s] == [0, 1, 2]
    assert steps[2][0] == {"id": None, "name": "get_weather",
                           "arguments": {"location": "Tokyo", "unit": "celsius"}, "index": 1}
    assert rest == []


def test_errors() -> None:
    with pytest.raises(ValueError):
        ToolCallAccumulator("cohere")
    acc = ToolCallAccumulator("anthropic")
    acc.push({"type": "content_block_start", "index": 0,
              "content_block": {"type": "tool_use", "id": "t", "name": "f", "input": {}}})
    acc.push({"type": "content_block_delta", "index": 0,
              "delta": {"type": "input_json_delta", "partial_json": '{"a": '}})
    with pytest.raises(MalformedOutputError) as exc:
        acc.push({"type": "content_block_stop", "index": 0})
    assert exc.value.code == "tool_call.invalid_arguments"
    with pytest.raises(TypeError):
        acc.push('{"type": "ping"}')  # type: ignore[arg-type]
    assert acc.finish() == []
    assert acc.finished
    with pytest.raises(ValueError):
        acc.push({"type": "ping"})


@pytest.mark.parametrize("cut", range(1, 30))
def test_any_split_gives_the_same_call(cut: int) -> None:
    text = '{"q": "café 🌍", "n": [1, 2.5, null]}'
    acc = ToolCallAccumulator("openai")
    acc.push({"choices": [{"index": 0, "delta": {"tool_calls": [
        {"index": 0, "id": "c", "function": {"name": "f", "arguments": ""}}]}}]})
    for piece in (text[:cut], text[cut:]):
        acc.push({"choices": [{"index": 0, "delta": {"tool_calls": [
            {"index": 0, "function": {"arguments": piece}}]}}]})
    assert acc.finish() == [{"id": "c", "name": "f", "arguments": json.loads(text), "index": 0}]
