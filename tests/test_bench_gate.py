"""Decision logic of benches/bench_gate.py (pure function, no criterion data)."""

from __future__ import annotations

import importlib.util
from pathlib import Path

_spec = importlib.util.spec_from_file_location("bench_gate", Path(__file__).parent.parent / "benches" / "bench_gate.py")
assert _spec and _spec.loader
bench_gate = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bench_gate)
classify = bench_gate.classify


def test_within_threshold_passes():
    assert classify("a/x", 100.0, 120.0, 25)[0] == "pass"
    assert classify("a/x", 100.0, 125.0, 25)[0] == "pass"  # exactly 25% is not over
    assert classify("a/x", 100.0, 50.0, 25)[0] == "pass"


def test_over_threshold_fails():
    status, change = classify("a/x", 100.0, 126.0, 25)
    assert status == "fail"
    assert round(change) == 26


def test_1mb_benches_are_informational():
    assert classify("repair_json/1MB", 100.0, 1000.0, 25)[0] == "info"
    assert classify("repair_json/1MB", 100.0, 100.0, 25)[0] == "info"
    assert classify("repair_json/1KB", 100.0, 1000.0, 25)[0] == "fail"


def test_new_bench_never_fails():
    assert classify("a/new", None, 1e9, 25) == ("new", None)
    assert classify("a/zero", 0.0, 5.0, 25) == ("new", None)
