"""beacon's side of the differential repair run: the contract must hold."""

from __future__ import annotations

import importlib.util
import pathlib

_PATH = pathlib.Path(__file__).resolve().parents[1] / "benches" / "repair_differential.py"
_spec = importlib.util.spec_from_file_location("repair_differential", _PATH)
assert _spec is not None and _spec.loader is not None
rd = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rd)


def test_beacon_holds_the_repair_contract() -> None:
    stats = rd.check("beacon", rd._beacon, 400, 0)
    assert stats["a"] == [], "valid JSON changed"
    assert stats["b"] == [], "not idempotent"
    assert stats["c"] == [], "nondeterministic"
