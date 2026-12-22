"""`x-*` annotations, `nullable`, and the opt-in `dialect="2020-12"` (2.1)."""

from __future__ import annotations

import time

import pytest

import beacon
from beacon import Schema, SchemaError, schema_errors, validate_schema


def test_x_keys_are_annotations_by_default() -> None:
    assert schema_errors(1, {"type": "integer", "x-foo": {"any": 1}}) == []
    # nested, and in the compiled form
    nested = {"type": "object", "properties": {"a": {"type": "string", "x-ui": "textarea"}}}
    assert schema_errors({"a": "s"}, nested) == []
    assert schema_errors({"a": "s"}, Schema(nested)) == []


def test_x_keys_are_annotations_under_2020_12() -> None:
    assert schema_errors(1, {"type": "integer", "x-foo": 1}, dialect="2020-12") == []


def test_nullable_message() -> None:
    with pytest.raises(SchemaError) as info:
        validate_schema(None, {"type": "string", "nullable": True})
    assert info.value.code == "schema.nullable"
    assert '["string", "null"]' in str(info.value)
    with pytest.raises(SchemaError) as info:
        validate_schema(None, {"type": "string", "nullable": True}, dialect="2020-12")
    assert info.value.code == "schema.nullable"


def test_beacon_dialect_still_rejects_unknown() -> None:
    with pytest.raises(SchemaError) as info:
        schema_errors(1, {"foo": 1})
    # The exact 2.0.0 message and code.
    assert str(info.value).startswith("unsupported schema keyword \"foo\" at '#'")
    assert info.value.code == "schema.invalid"


def test_2020_12_unknown_is_annotation() -> None:
    assert schema_errors(1, {"foo": 1}, dialect="2020-12") == []


def test_ecma_pattern() -> None:
    schema = {"pattern": "^(?=a)\\w+$"}
    assert schema_errors("ab", schema, dialect="2020-12") == []
    assert [e["keyword"] for e in schema_errors("ba", schema, dialect="2020-12")] == ["pattern"]
    with pytest.raises(SchemaError):
        schema_errors("ab", schema)


def test_ecma_pattern_features() -> None:
    def ok(pattern: str, text: str) -> bool:
        return schema_errors(text, {"pattern": pattern}, dialect="2020-12") == []

    assert ok("(?<=\\$)\\d+", "$42")
    assert not ok("(?<=\\$)\\d+", "42")
    assert ok("^(\\w)\\1$", "aa")
    assert not ok("^(\\w)\\1$", "ab")
    assert ok("^\\p{L}+$", "héllo")
    assert not ok("^\\p{L}+$", "h3llo")


def test_catastrophic_pattern_hits_step_limit() -> None:
    schema = {"pattern": "^(a+)+$"}
    text = "a" * 30 + "!"
    messages = []
    started = time.perf_counter()
    for _ in range(3):
        with pytest.raises(SchemaError) as info:
            schema_errors(text, schema, dialect="2020-12")
        assert info.value.code == "schema.pattern_limit"
        messages.append(str(info.value))
    assert time.perf_counter() - started < 5
    assert len(set(messages)) == 1
    # The compiled form hits the same limit.
    compiled = Schema(schema, dialect="2020-12")
    with pytest.raises(SchemaError) as info:
        schema_errors(text, compiled)
    assert str(info.value) == messages[0]


@pytest.mark.parametrize("pattern", ["a(?=[^!]*$)b", "a(?=(?:a(?=[^!]*$))*$)b"])
def test_forward_work_is_bounded(pattern: str) -> None:
    # Forward scanning in lookaheads, with no backtracking at all: quadratic and
    # cubic work that the step limit has to count (R11).
    schema = {"pattern": pattern}
    text = "a" * 80_000
    messages = []
    for _ in range(2):
        started = time.perf_counter()
        with pytest.raises(SchemaError) as info:
            schema_errors(text, schema, dialect="2020-12")
        assert time.perf_counter() - started < 2
        assert info.value.code == "schema.pattern_limit"
        messages.append(str(info.value))
    assert messages[0] == messages[1]
    assert "10000000 regex engine steps" in messages[0]


def test_honest_quadratic_patterns_stay_under_the_limit() -> None:
    assert [e["keyword"] for e in schema_errors("a" * 450, {"pattern": "a.*!"}, dialect="2020-12")] == ["pattern"]
    text = "1" * 501 + "x"
    assert [e["keyword"] for e in schema_errors(text, {"pattern": r"\d+$"}, dialect="2020-12")] == ["pattern"]


def test_long_pattern_is_rejected() -> None:
    with pytest.raises(SchemaError) as info:
        schema_errors("a", {"pattern": "a" * 1001}, dialect="2020-12")
    assert info.value.code == "schema.pattern_limit"
    assert schema_errors("a" * 1000, {"pattern": "a" * 1000}, dialect="2020-12") == []


def test_anchor() -> None:
    schema = {"$defs": {"A": {"$anchor": "foo", "type": "integer"}}, "$ref": "#foo"}
    errs = schema_errors("x", schema, dialect="2020-12")
    assert [e["keyword"] for e in errs] == ["type"]
    assert schema_errors(1, schema, dialect="2020-12") == []
    with pytest.raises(SchemaError):
        schema_errors(1, schema)


def test_unevaluated_items() -> None:
    schema = {"prefixItems": [{"type": "integer"}], "unevaluatedItems": False}
    errs = schema_errors([1, 2], schema, dialect="2020-12")
    assert errs == [{"path": "", "keyword": "unevaluatedItems", "message": "unevaluated item 1 is not allowed"}]
    assert schema_errors([1], schema, dialect="2020-12") == []
    with pytest.raises(SchemaError):
        schema_errors([1], schema)


def test_unevaluated_items_sees_through_applicators() -> None:
    schema = {
        "prefixItems": [{"type": "integer"}],
        "allOf": [{"prefixItems": [True, {"type": "string"}]}],
        "unevaluatedItems": {"type": "boolean"},
    }
    assert schema_errors([1, "a", True], schema, dialect="2020-12") == []
    errs = schema_errors([1, "a", 3], schema, dialect="2020-12")
    assert [(e["path"], e["keyword"]) for e in errs] == [("/2", "type")]


def test_assert_formats() -> None:
    schema = {"format": "date"}
    assert schema_errors("2026-13-01", schema, dialect="2020-12") == []
    errs = schema_errors("2026-13-01", schema, dialect="2020-12", assert_formats=True)
    assert [e["keyword"] for e in errs] == ["format"]
    assert schema_errors("2026-12-01", schema, dialect="2020-12", assert_formats=True) == []
    # unknown formats are accepted
    assert schema_errors("anything", {"format": "color"}, dialect="2020-12", assert_formats=True) == []


@pytest.mark.parametrize(
    ("fmt", "good", "bad"),
    [
        ("date", "2024-02-29", "2023-02-29"),
        ("time", "23:59:60Z", "24:00:00Z"),
        ("date-time", "2026-12-12T10:20:30.5+01:00", "2026-12-12 10:20:30"),
        ("email", "alice@example.com", "alice@@example.com"),
        ("ipv4", "192.168.0.1", "192.168.0.01"),
        ("ipv6", "::ffff:192.168.0.1", "1:2:3:4:5:6:7:8:9"),
        ("uuid", "2eb8aa08-aa98-11ea-b4aa-73b441d16380", "2eb8aa08-aa98-11ea-b4aa-73b441d1638"),
        ("uri", "https://example.com/a?b=c#d", "//example.com/no-scheme"),
        ("json-pointer", "/a/b~1c", "a/b"),
    ],
)
def test_format_checkers(fmt: str, good: str, bad: str) -> None:
    schema = {"format": fmt}
    assert schema_errors(good, schema, dialect="2020-12", assert_formats=True) == []
    assert len(schema_errors(bad, schema, dialect="2020-12", assert_formats=True)) == 1


@pytest.mark.parametrize("fmt", ["date", "time", "date-time", "email", "ipv4", "ipv6", "uuid", "uri"])
@pytest.mark.parametrize("dialect", ["beacon", "2020-12"])
def test_non_ascii_strings_are_invalid_not_a_crash(fmt: str, dialect: str) -> None:
    # "12:34:5é" used to panic in the Rust checker (PanicException).
    for text in ["12:34:5é", "2024-02-2é", "é", "2024-02-29T12:34:5é", "日本語@example.com", "http://exämple.com/🌍"]:
        errs = schema_errors(text, {"format": fmt}, dialect=dialect, assert_formats=True)
        assert [e["keyword"] for e in errs] == ["format"], (fmt, text)


def test_json_pointer_allows_unicode() -> None:
    schema = {"format": "json-pointer"}
    assert schema_errors("/é/日", schema, assert_formats=True) == []
    assert len(schema_errors("é", schema, assert_formats=True)) == 1


def test_dynamic_ref_unsupported() -> None:
    schema = {"$dynamicRef": "#meta"}
    with pytest.raises(SchemaError):
        schema_errors(1, schema)
    with pytest.raises(SchemaError):
        schema_errors(1, schema, dialect="2020-12")


def test_unknown_dialect_raises_value_error() -> None:
    # A plain ValueError: it has no `.code` (JS reports schema.invalid_dialect).
    with pytest.raises(ValueError) as info:
        schema_errors(1, {}, dialect="draft-07")
    assert type(info.value) is ValueError
    assert not hasattr(info.value, "code")
    with pytest.raises(ValueError):
        schema_errors(1, {}, dialect="draft-07")
    with pytest.raises(ValueError):
        validate_schema(1, {}, dialect="2019-09")
    with pytest.raises(ValueError):
        Schema({}, dialect="nope")


def test_schema_object_options() -> None:
    s = Schema({"foo": 1, "format": "ipv4"}, dialect="2020-12", assert_formats=True)
    assert len(schema_errors("1.2.3", s)) == 1
    assert schema_errors("1.2.3.4", s) == []
    with pytest.raises(beacon.SchemaValidationError):
        validate_schema("x", s)


# ---- `$ref` into subtrees the keyword walk skips (x-* annotations, unknown keywords)


def test_ref_into_x_subtree_is_compiled() -> None:
    schema = {"x-defs": {"S": {"type": "string", "pattern": "^a"}}, "$ref": "#/x-defs/S"}
    # Used to report a false pattern violation: the regex was never compiled.
    assert schema_errors("abc", schema) == []
    assert [e["keyword"] for e in schema_errors("xbc", schema)] == ["pattern"]
    assert schema_errors("abc", Schema(schema)) == []


def test_ref_into_x_subtree_rejects_unknown_keywords_and_bad_regexes() -> None:
    with pytest.raises(SchemaError) as info:
        schema_errors(1, {"x-defs": {"S": {"foo": 1}}, "$ref": "#/x-defs/S"})
    assert str(info.value) == "unsupported schema keyword \"foo\" at '#/x-defs/S'"
    for dialect in ("beacon", "2020-12"):
        with pytest.raises(SchemaError):
            schema_errors("a", {"x-defs": {"S": {"pattern": "("}}, "$ref": "#/x-defs/S"}, dialect=dialect)


def test_openapi_components_shape_under_2020_12() -> None:
    schema = {"components": {"S": {"type": "string", "pattern": "^a(?=b)"}}, "$ref": "#/components/S"}
    assert schema_errors("abc", schema, dialect="2020-12") == []
    assert [e["keyword"] for e in schema_errors("acb", schema, dialect="2020-12")] == ["pattern"]
    bad = {"components": {"S": {"pattern": "\\:"}}, "$ref": "#/components/S"}
    with pytest.raises(SchemaError):
        schema_errors("a", bad, dialect="2020-12")


def test_cyclic_ref_through_x_subtree_terminates() -> None:
    schema = {"x-defs": {"A": {"$ref": "#/x-defs/B"}, "B": {"$ref": "#/x-defs/A"}}, "$ref": "#/x-defs/A"}
    for dialect in ("beacon", "2020-12"):
        with pytest.raises(SchemaError):
            schema_errors(1, schema, dialect=dialect)
