"""Compat shims: partial-json-parser and json_repair look-alikes."""

from __future__ import annotations

import pytest

from beacon_stream import MalformedOutputError
from beacon_stream.compat import json_repair as jr
from beacon_stream.compat.partial_json import Allow, loads, parse


def test_allow_bit_values():
    assert (Allow.STR, Allow.NUM, Allow.ARR, Allow.OBJ) == (0x1, 0x2, 0x4, 0x8)
    assert (Allow.NULL, Allow.BOOL, Allow.NAN, Allow.INFINITY) == (0x10, 0x20, 0x40, 0x80)
    assert Allow.SPECIAL == 0x1F0
    assert Allow.ATOM == 0x1F3
    assert Allow.COLLECTION == 0xC
    assert Allow.ALL == 0x1FF


def test_loads_basic_call_shapes():
    assert loads('{"a": 1, "b": [1, 2') == {"a": 1, "b": [1, 2]}
    assert loads('{"a": "xy') == {"a": "xy"}
    assert loads('{"a": 1}') == {"a": 1}
    assert parse('[1, 2') == [1, 2]
    assert loads('{"a": "xy', allow=Allow.ALL) == {"a": "xy"}


def test_allow_str_dropped():
    assert loads('{"a": 1, "b": "xy', Allow.ALL - Allow.STR) == {"a": 1}
    assert loads('["a", "b', Allow.ALL - Allow.STR) == ["a"]


def test_allow_num_dropped():
    assert loads('[1, 2, 3', Allow.ALL - Allow.NUM) == [1, 2]
    assert loads('{"a": 1, "b": 2', Allow.ALL - Allow.NUM) == {"a": 1}


def test_allow_collections_dropped():
    assert loads('{"a": 1, "b": [1, 2', Allow.ALL - Allow.ARR) == {"a": 1}
    assert loads('[1, {"a": 2', Allow.ALL - Allow.OBJ) == [1]


def test_nothing_allowed_raises():
    with pytest.raises(MalformedOutputError):
        loads('"abc', Allow.ALL - Allow.STR)


def test_invalid_input_raises_value_error():
    with pytest.raises(ValueError):
        loads("")
    with pytest.raises(MalformedOutputError):
        loads("not json at all")


def test_json_repair_returns_string():
    assert jr.repair_json("{'a': 1,}") == '{"a": 1}'
    assert jr.repair_json('{"a": "é",}') == '{"a": "é"}'
    assert jr.repair_json('{"a": "é"}', ensure_ascii=True) == '{"a": "\\u00e9"}'


def test_json_repair_return_objects_and_loads():
    assert jr.repair_json("{a: 1,}", return_objects=True) == {"a": 1}
    assert jr.loads("[1, 2,") == [1, 2]


def test_json_repair_unsupported_kwargs_raise_typeerror():
    with pytest.raises(TypeError, match="skip_json_loads"):
        jr.repair_json("{}", skip_json_loads=True)
    with pytest.raises(TypeError, match="logging.*stream_stable|stream_stable.*logging"):
        jr.repair_json("{}", logging=True, stream_stable=True)
    with pytest.raises(TypeError, match="logging"):
        jr.loads("{}", logging=True)


def test_json_repair_no_json_raises():
    with pytest.raises(MalformedOutputError):
        jr.repair_json("")


def test_beacon_reexports_compat():
    beacon_pj = pytest.importorskip("beacon.compat.partial_json")
    assert beacon_pj.loads is loads
