"""Differential oracle: beacon's ``dialect="2020-12"`` against ``jsonschema``.

Thirty fixed schemas are taken from the vendored JSON-Schema-Test-Suite (by file and group
description). For each one, hypothesis generates instances (the suite's own instances for that
group plus random JSON built from the strings and numbers the schema and its tests mention) and the
verdicts must agree:

    (beacon.schema_errors(x, schema, dialect="2020-12") == []) == jsonschema.Draft202012Validator(schema).is_valid(x)

``format`` is an annotation on both sides (no format checker, ``assert_formats=False``).
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

jsonschema = pytest.importorskip("jsonschema")
pytest.importorskip("hypothesis")
from hypothesis import HealthCheck, given, settings  # noqa: E402
from hypothesis import strategies as st  # noqa: E402

import beacon  # noqa: E402

SUITE_DIR = Path(__file__).resolve().parent / "vendor" / "JSON-Schema-Test-Suite" / "tests" / "draft2020-12"

# (file, group description): fixed, so a suite bump that renames a group fails loudly.
SCHEMAS = [
    ("additionalProperties.json", "additionalProperties being false does not allow other properties"),
    ("additionalProperties.json", "additionalProperties with schema"),
    ("allOf.json", "allOf with base schema"),
    ("allOf.json", "allOf combined with anyOf, oneOf"),
    ("anyOf.json", "anyOf complex types"),
    ("const.json", "const with object"),
    ("const.json", "const with 0 does not match other zero-like types"),
    ("contains.json", "contains keyword validation"),
    ("contains.json", "items + contains"),
    ("dependentRequired.json", "multiple dependents required"),
    ("dependentSchemas.json", "single dependency"),
    ("enum.json", "heterogeneous enum validation"),
    ("enum.json", "enums in properties"),
    ("if-then-else.json", "validate against correct branch, then vs else"),
    ("items.json", "items and subitems"),
    ("items.json", "prefixItems with no additional items allowed"),
    ("maxLength.json", "maxLength validation"),
    ("minimum.json", "minimum validation with signed integer"),
    ("multipleOf.json", "by number"),
    ("not.json", "not more complex schema"),
    ("oneOf.json", "oneOf complex types"),
    ("pattern.json", "pattern validation"),
    ("patternProperties.json", "multiple simultaneous patternProperties are validated"),
    ("properties.json", "properties, patternProperties, additionalProperties interaction"),
    ("propertyNames.json", "propertyNames validation with pattern"),
    ("ref.json", "nested refs"),
    ("required.json", "required validation"),
    ("type.json", "multiple types can be specified in an array"),
    ("uniqueItems.json", "uniqueItems validation"),
    ("unevaluatedProperties.json", "unevaluatedProperties with nested properties"),
]
assert len(SCHEMAS) == 30

# Floats used by the large/denormal oracle run (non-multipleOf schemas only).
EXTREME_NUMBERS = [1e20, float(2**53), 1e16, 5e-324, -5e-324, -1e300, 1e300, 2.2250738585072014e-308]


def load_group(file: str, description: str) -> dict:
    groups = [g for g in json.loads((SUITE_DIR / file).read_text(encoding="utf-8")) if g["description"] == description]
    assert len(groups) == 1, f"{file}: {description!r} matched {len(groups)} groups"
    return groups[0]


def walk(value: object, strings: set, numbers: set) -> None:
    if isinstance(value, bool) or value is None:
        return
    if isinstance(value, str):
        strings.add(value)
    elif isinstance(value, (int, float)):
        numbers.add(value)
    elif isinstance(value, list):
        for item in value:
            walk(item, strings, numbers)
    elif isinstance(value, dict):
        for key, item in value.items():
            strings.add(key)
            walk(item, strings, numbers)


def instance_strategy(group: dict, *, extreme_floats: bool = False) -> st.SearchStrategy:
    strings: set = {"", "a", "foo", "bar"}
    numbers: set = {0, 1, -1, 2, 3, 1.5, 0.5}
    suite_instances = [t["data"] for t in group["tests"]]
    walk(group["schema"], strings, numbers)
    for data in suite_instances:
        walk(data, strings, numbers)
    texts = st.one_of(st.sampled_from(sorted(strings)), st.text(max_size=6))
    if extreme_floats:
        numbers.update(EXTREME_NUMBERS)
        floats = st.floats(allow_nan=False, allow_infinity=False, width=64)
        integers = st.integers(2**53 - 8, 2**53 + 8)
    else:
        # |x| <= 1e9: see test_known_disagreement_floats_beyond_2_53.
        floats = st.floats(min_value=-1e9, max_value=1e9, allow_nan=False, allow_infinity=False, width=32)
        integers = st.integers(-(2**40), 2**40)
    nums = st.one_of(st.sampled_from(sorted(numbers, key=repr)), integers, floats)
    scalars = st.one_of(st.none(), st.booleans(), nums, texts)
    keys = st.one_of(st.sampled_from(sorted(strings)), st.text(max_size=4))
    random_json = st.recursive(
        scalars,
        lambda children: st.one_of(
            st.lists(children, max_size=4),
            st.dictionaries(keys, children, max_size=4),
        ),
        max_leaves=10,
    )
    return st.one_of(st.sampled_from(suite_instances), random_json)


@pytest.mark.parametrize("file,description", SCHEMAS, ids=[f"{f}::{d}" for f, d in SCHEMAS])
def test_beacon_agrees_with_jsonschema(file: str, description: str) -> None:
    check_agreement(load_group(file, description), extreme_floats=False, max_examples=300)


NON_MULTIPLE_OF_SCHEMAS = [
    (f, d) for f, d in SCHEMAS if "multipleOf" not in json.dumps(load_group(f, d)["schema"])
]


@pytest.mark.parametrize(
    "file,description", NON_MULTIPLE_OF_SCHEMAS, ids=[f"{f}::{d}" for f, d in NON_MULTIPLE_OF_SCHEMAS]
)
def test_beacon_agrees_with_jsonschema_on_large_and_denormal_floats(file: str, description: str) -> None:
    """Without ``multipleOf`` anywhere in the schema, the float bound does not apply: floats across the whole range."""
    check_agreement(load_group(file, description), extreme_floats=True, max_examples=200)


def check_agreement(group: dict, *, extreme_floats: bool, max_examples: int) -> None:
    schema = group["schema"]
    compiled = beacon.Schema(schema, dialect="2020-12")
    oracle = jsonschema.Draft202012Validator(schema)
    oracle.check_schema(schema)

    @settings(
        max_examples=max_examples,
        deadline=None,
        derandomize=True,
        database=None,
        suppress_health_check=[HealthCheck.too_slow, HealthCheck.data_too_large],
    )
    @given(instance_strategy(group, extreme_floats=extreme_floats))
    def check(instance: object) -> None:
        mine = beacon.schema_errors(instance, compiled, dialect="2020-12") == []
        theirs = oracle.is_valid(instance)
        assert mine == theirs, f"beacon says valid={mine}, jsonschema says valid={theirs}: {json.dumps(instance)}"

    check()


def test_known_disagreement_floats_beyond_2_53() -> None:
    """The one documented disagreement, which is why the oracle's floats stay within 1e9.

    beacon reads a float as the decimal its shortest round-trip text spells (docs/blocks_reference.md:
    "``multipleOf`` is exact for decimals"), so ``2.342194057628877e16`` is the integer
    23421940576288770, a multiple of 3. ``jsonschema`` divides the binary double
    (23421940576288768, not a multiple of 3) and says otherwise.
    """
    schema = {"multipleOf": 3}
    x = 2.342194057628877e16
    assert beacon.schema_errors(x, schema, dialect="2020-12") == []
    assert not jsonschema.Draft202012Validator(schema).is_valid(x)


def test_known_issue_denormal_multiple_of_is_pinned() -> None:
    # known issue, parked for maintainer: denormal multipleOf
    # 5e-324 is not a multiple of 2, but beacon reports it valid in both dialects. 1e-300 is rejected.
    # Fixing this would change 2.0.0 output, so the maintainer decides. jsonschema says invalid.
    schema = {"multipleOf": 2}
    for dialect in ("beacon", "2020-12"):
        assert beacon.schema_errors(5e-324, schema, dialect=dialect) == []
        assert beacon.schema_errors(1e-300, schema, dialect=dialect) != []
    assert not jsonschema.Draft202012Validator(schema).is_valid(5e-324)


def test_suite_instances_agree_with_jsonschema_too() -> None:
    """Sanity: on the suite's own instances for these 30 groups, jsonschema matches the expected verdicts."""
    for file, description in SCHEMAS:
        group = load_group(file, description)
        oracle = jsonschema.Draft202012Validator(group["schema"])
        for test in group["tests"]:
            assert oracle.is_valid(test["data"]) == test["valid"], f"{file}::{description}::{test['description']}"
