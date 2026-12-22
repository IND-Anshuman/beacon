from __future__ import annotations

import pytest
from hypothesis import given, settings
from hypothesis import strategies as st
from test_validate_schema import CORPUS, INTENT

import beacon
from beacon import Schema, SchemaError, SchemaValidationError, schema_errors, schema_from_model, validate_schema

SCHEMAS = [schema for _, schema in CORPUS.values()] + [
    {"type": "string", "pattern": "^[a-z]+$"},
    {"type": "object", "patternProperties": {"^x": {"type": "integer"}}, "additionalProperties": False},
    True,
    False,
]
INSTANCES = [instance for instance, _ in CORPUS.values()]

json_values = st.recursive(
    st.none() | st.booleans() | st.integers(-5, 5) | st.floats(allow_nan=False, allow_infinity=False) | st.text(max_size=6),
    lambda children: st.lists(children, max_size=3) | st.dictionaries(st.text(max_size=4), children, max_size=3),
    max_leaves=8,
)


def run(fn, *args):  # type: ignore[no-untyped-def]
    try:
        return ("ok", fn(*args))
    except Exception as e:  # noqa: BLE001
        return ("err", type(e).__name__, str(e))


@settings(max_examples=200, deadline=None)
@given(schema=st.sampled_from(SCHEMAS), instance=st.sampled_from(INSTANCES) | json_values)
def test_schema_equals_dict(schema, instance) -> None:  # type: ignore[no-untyped-def]
    def compiled():  # type: ignore[no-untyped-def]
        return schema_errors(instance, Schema(schema))

    assert run(compiled) == run(schema_errors, instance, schema)


def test_bad_schema_raises_at_construction() -> None:
    with pytest.raises(SchemaError):
        Schema({"type": 3})


def test_pydantic_model() -> None:
    pydantic = pytest.importorskip("pydantic")

    class Model(pydantic.BaseModel):
        name: str
        age: int = pydantic.Field(ge=0)

    s = Schema(Model)
    assert s.schema == schema_from_model(Model)
    assert schema_errors({"name": "a", "age": -1}, s) == schema_errors({"name": "a", "age": -1}, schema_from_model(Model))


def test_schema_property_is_a_copy() -> None:
    s = Schema(INTENT)
    s.schema["type"] = "string"
    assert s.schema == INTENT
    assert schema_errors({"intent": "cancel", "confidence": 0.5}, s) == []


def test_validate_schema_and_extract_accept_schema() -> None:
    s = Schema(INTENT)
    validate_schema({"intent": "cancel", "confidence": 0.9}, s)
    with pytest.raises(SchemaValidationError):
        validate_schema({"intent": "x", "confidence": 0.9}, s)
    assert beacon.extract_json('x {"intent": "cancel", "confidence": 1}', schema=s) == {"intent": "cancel", "confidence": 1}
    with pytest.raises(SchemaValidationError):
        beacon.extract_json('{"intent": "nope", "confidence": 1}', schema=s)
    assert beacon.repair_json('{"intent": "cancel", "confidence": 1,}', schema=s).value["intent"] == "cancel"
    with pytest.raises(SchemaValidationError):
        beacon.repair_json('{"intent": "nope", "confidence": 1,}', schema=s)


def test_schema_exported() -> None:
    assert "Schema" in beacon.__all__


def test_schema_is_isolated_from_source_mutation() -> None:
    d = {"type": "object", "properties": {"a": {"type": "string"}}}
    s = Schema(d)
    d["properties"]["a"]["type"] = "integer"
    assert s.schema["properties"]["a"]["type"] == "string"
    assert "integer" not in repr(s)
    assert schema_errors({"a": "x"}, s) == []
    assert len(schema_errors({"a": 1}, s)) == 1
