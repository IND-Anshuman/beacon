"""llm-beacon re-exports the engine from beacon-stream: one copy of every
class, shared errors, and a loud failure when the two versions differ."""

from __future__ import annotations

import importlib
import pickle

import pytest

import beacon
import beacon_stream
from beacon import errors as beacon_errors


def test_engine_errors_are_one_class() -> None:
    assert beacon.MalformedOutputError is beacon_stream.MalformedOutputError
    assert beacon.NoJSONFoundError is beacon_stream.NoJSONFoundError
    assert beacon.NoToolCallFoundError is beacon_stream.NoToolCallFoundError
    assert beacon.BeaconError is beacon_stream.BeaconError
    assert beacon_errors.BeaconError is beacon_stream.errors.BeaconError
    with pytest.raises(beacon_stream.NoJSONFoundError):
        beacon.extract_json("x")
    with pytest.raises(beacon.MalformedOutputError):
        beacon.extract_json('{"a":')
    assert issubclass(beacon.SchemaError, beacon_stream.BeaconError)
    assert issubclass(beacon.TemplateError, beacon_stream.BeaconError)


def test_positioned_engine_error_survives_pickle() -> None:
    with pytest.raises(beacon.MalformedOutputError) as exc:
        beacon.extract_json('{"a":')
    err = exc.value
    assert err.position is not None and err.line is not None and err.column is not None
    back = pickle.loads(pickle.dumps(err))
    assert type(back) is type(err)
    assert type(back) is beacon_stream.MalformedOutputError
    assert back.code == err.code
    assert back.position == err.position
    assert back.line == err.line
    assert back.column == err.column
    assert str(back) == str(err)


def test_shared_objects() -> None:
    for name in (
        "StreamParser",
        "StreamToolCalls",
        "StreamUpdate",
        "ToolCallAccumulator",
        "stream_json",
        "stream_tool_calls",
        "parse_partial",
        "parse_tool_call",
        "parse_tool_calls",
        "extract_json_detailed",
        "Extraction",
        "PartialResult",
        "Repair",
        "RepairResult",
    ):
        assert getattr(beacon, name) is getattr(beacon_stream, name), name


def test_schema_param_still_works() -> None:
    with pytest.raises(beacon.SchemaValidationError):
        beacon.extract_json('{"a": 1}', schema={"type": "object", "required": ["b"]})
    with pytest.raises(beacon.SchemaValidationError):
        beacon.repair_json('{"a": 1,}', schema={"type": "object", "required": ["b"]})
    assert beacon.extract_json('{"a": 1}', schema={"type": "object"}) == {"a": 1}


def test_native_has_no_engine() -> None:
    for name in ("parse_partial", "extract_json", "repair_json", "parse_tool_call", "JsonStream", "ToolCallStream"):
        assert not hasattr(beacon._beacon_native, name), name


def test_explain_uses_llm_beacon_guidance() -> None:
    err = beacon.NoJSONFoundError("no json", code="json.not_found")
    assert beacon_stream.errors._guidance_for is beacon_errors.guidance_for
    text = err.explain()
    assert text.startswith("[json.not_found]")
    cause, fix = beacon_errors.guidance_for("json.not_found")
    assert f"Cause: {cause}" in text
    assert "repair_json" in text


def test_version_mismatch_raises(monkeypatch: pytest.MonkeyPatch) -> None:
    native = beacon._beacon_native.VERSION
    monkeypatch.setattr(beacon_stream, "__version__", "0.0.0")
    try:
        with pytest.raises(ImportError) as exc:
            importlib.reload(beacon)
        msg = str(exc.value)
        assert "0.0.0" in msg and native in msg
        assert "beacon-stream" in msg
    finally:
        monkeypatch.undo()
        importlib.reload(beacon)
