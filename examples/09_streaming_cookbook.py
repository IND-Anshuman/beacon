"""Streaming tool calls from OpenAI, Anthropic and Gemini into a UI, with beacon.

Each provider streams a tool call as many small events. ``ToolCallAccumulator``
turns them into complete calls, and ``partial()`` shows the calls while they
are still arriving, so a UI can render "get_weather(city: Par…)" as it types.

This file runs offline: it replays recorded event streams from
``tests/fixtures/provider_streams/`` instead of calling the providers, so CI
checks it on every change. With a live client, push the SDK's events instead:

    # OpenAI Chat Completions
    for chunk in client.chat.completions.create(..., stream=True):
        acc.push(chunk.model_dump())

    # OpenAI Responses
    for event in client.responses.create(..., stream=True):
        acc.push(event.model_dump())

    # Anthropic (raw events: stream=True, not the .stream() helper)
    for event in client.messages.create(..., stream=True):
        acc.push(event.model_dump())

    # Gemini (google-genai)
    for chunk in client.models.generate_content_stream(...):
        acc.push(chunk.model_dump())

Run: python examples/09_streaming_cookbook.py
"""

from __future__ import annotations

import json
import pathlib
from collections.abc import Iterable, Iterator
from typing import Any

from beacon import ToolCallAccumulator

FIXTURES = pathlib.Path(__file__).resolve().parents[1] / "tests" / "fixtures" / "provider_streams"
PROVIDERS = ("openai", "openai_responses", "anthropic", "gemini")


def recorded_events(provider: str) -> Iterator[dict[str, Any]]:
    """Replays a recorded stream: one provider event (a dict) per line."""
    with open(FIXTURES / f"{provider}.jsonl", encoding="utf-8") as f:
        for line in f:
            if line.strip():
                yield json.loads(line)


def render(calls: list[dict[str, Any]]) -> str:
    """What a UI would show for the calls so far."""
    lines = []
    for c in calls:
        so_far = c["arguments"] if isinstance(c["arguments"], dict) else {}
        args = ", ".join(f"{k}: {json.dumps(v, ensure_ascii=False)}" for k, v in so_far.items())
        status = "done" if c["complete"] else "…"
        lines.append(f"{c['name'] or '?'}({args}) {status}")
    return " | ".join(lines)


def stream_to_ui(provider: str, events: Iterable[dict[str, Any]]) -> tuple[list[str], list[dict[str, Any]]]:
    """Feeds events through beacon; returns the UI frames and the finished calls.

    A frame is emitted only when the rendered text changes, the way a UI would
    re-render. Finished calls are what you execute: they are complete, parsed
    JSON objects, never a guess at half-received arguments.
    """
    acc = ToolCallAccumulator(provider)
    frames: list[str] = []
    finished: list[dict[str, Any]] = []
    for event in events:
        finished += acc.push(event)
        frame = render(acc.partial())
        if frame and (not frames or frames[-1] != frame):
            frames.append(frame)
    finished += acc.finish()
    return frames, finished


def main() -> None:
    for provider in PROVIDERS:
        frames, calls = stream_to_ui(provider, recorded_events(provider))
        print(f"== {provider}: {len(frames)} UI frames")
        for frame in frames:
            print("  ", frame)
        for call in calls:
            print("   run:", call["name"], json.dumps(call["arguments"], ensure_ascii=False))


if __name__ == "__main__":
    main()
