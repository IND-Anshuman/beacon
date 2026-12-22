"""The streaming cookbook runs offline from recorded fixtures; CI keeps it working."""

from __future__ import annotations

import importlib.util
import pathlib

import pytest

_PATH = pathlib.Path(__file__).resolve().parents[1] / "examples" / "09_streaming_cookbook.py"
_spec = importlib.util.spec_from_file_location("streaming_cookbook", _PATH)
assert _spec is not None and _spec.loader is not None
cookbook = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(cookbook)


@pytest.mark.parametrize("provider", cookbook.PROVIDERS)
def test_recipe_streams_to_finished_calls(provider: str) -> None:
    frames, calls = cookbook.stream_to_ui(provider, cookbook.recorded_events(provider))
    assert calls, "no tool call completed"
    assert all(isinstance(c["arguments"], dict) and c["name"] for c in calls)
    assert frames, "no UI frame rendered"
    # the last frame shows every call finished, with the final arguments
    assert frames[-1].count("done") == len(calls)
    # the same events always give the same frames and calls
    assert cookbook.stream_to_ui(provider, cookbook.recorded_events(provider)) == (frames, calls)


def test_main_prints_every_provider(capsys: pytest.CaptureFixture[str]) -> None:
    cookbook.main()
    out = capsys.readouterr().out
    for provider in cookbook.PROVIDERS:
        assert f"== {provider}:" in out
