"""The official JSON-Schema-Test-Suite (draft 2020-12) run against ``dialect="2020-12"``.

Every test in ``tests/vendor/JSON-Schema-Test-Suite/tests/draft2020-12/*.json`` (top level; the
``optional/`` directory is not vendored) must satisfy
``(schema_errors(data, schema, dialect="2020-12") == []) == valid``, except the tests listed in
``tests/json_schema_suite_skip.txt``. A skipped test is still run: if it starts passing the runner
fails, so the skip list cannot rot. ``tests/conftest.py`` prints the pass rate at the end of the
session.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

import beacon

HERE = Path(__file__).resolve().parent
SUITE_DIR = HERE / "vendor" / "JSON-Schema-Test-Suite" / "tests" / "draft2020-12"
SKIP_FILE = HERE / "json_schema_suite_skip.txt"

# A skip reason must start with one of these (the Task 8 brief's allowed reasons).
ALLOWED_REASONS = (
    "$dynamicRef",
    "remote refs",
    "optional/format",
    "optional/ float or bignum",
)


def load_skips() -> dict[tuple[str, str, str], str]:
    skips: dict[tuple[str, str, str], str] = {}
    for number, raw in enumerate(SKIP_FILE.read_text(encoding="utf-8").splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        key_part, sep, reason = line.rpartition(" # ")
        if not sep:
            raise ValueError(f"{SKIP_FILE.name}:{number}: every skip needs a '# reason'")
        reason = reason.strip()
        if not reason.startswith(ALLOWED_REASONS):
            raise ValueError(f"{SKIP_FILE.name}:{number}: reason {reason!r} is not one of {ALLOWED_REASONS}")
        parts = key_part.strip().split("::", 2)
        if len(parts) != 3:
            raise ValueError(f"{SKIP_FILE.name}:{number}: expected 'file::group description::test description'")
        key = (parts[0], parts[1], parts[2])
        if key in skips:
            raise ValueError(f"{SKIP_FILE.name}:{number}: duplicate entry {key!r}")
        skips[key] = reason
    return skips


def load_cases() -> list[tuple[str, str, str, dict, object, bool]]:
    cases = []
    for path in sorted(SUITE_DIR.glob("*.json")):
        for group in json.loads(path.read_text(encoding="utf-8")):
            for test in group["tests"]:
                cases.append((path.name, group["description"], test["description"], group["schema"], test["data"], test["valid"]))
    return cases


SKIPS = load_skips()
CASES = load_cases()


def case_id(case: tuple) -> str:
    return f"{case[0]}::{case[1]}::{case[2]}"


def verdict(schema: object, data: object) -> bool | str:
    """True/False for valid/invalid; the error code when the schema or call raises."""
    try:
        return beacon.schema_errors(data, schema, dialect="2020-12") == []
    except beacon.SchemaError as exc:
        return f"SchemaError({exc.code})"


@pytest.mark.parametrize("case", CASES, ids=case_id)
def test_suite_case(case: tuple) -> None:
    file, group, test, schema, data, valid = case
    reason = SKIPS.get((file, group, test))
    got = verdict(schema, data)
    if reason is None:
        assert got is valid, f"expected valid={valid}, beacon said {got}"
        return
    if got is valid:
        pytest.fail(f"listed in {SKIP_FILE.name} ({reason}) but now passes: remove it from the skip list")
    pytest.skip(reason)


def test_skip_list_entries_match_real_tests() -> None:
    known = {(c[0], c[1], c[2]) for c in CASES}
    stale = sorted(set(SKIPS) - known)
    assert not stale, f"skip entries that match no test in the vendored suite: {stale[:5]}"


def test_suite_is_vendored() -> None:
    assert len(CASES) > 1000, "the vendored suite is missing or truncated"
