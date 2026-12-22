from __future__ import annotations

from typing import Any, Callable

from beacon.errors import BeaconError
from beacon.snapshots import to_snapshot_data


def outcome(fn: Callable[..., Any], *args: Any, **kwargs: Any) -> dict[str, Any]:
    """Run a block and capture its result *or* its error as snapshot data."""
    try:
        return {"ok": to_snapshot_data(fn(*args, **kwargs))}
    except (BeaconError, ValueError, TypeError) as exc:
        return {"error": to_snapshot_data(exc)}


# ---- JSON-Schema-Test-Suite pass rate (tests/test_json_schema_suite.py) ----

_SUITE_NODE = "test_json_schema_suite.py::test_suite_case"
_suite_counts = {"passed": 0, "skipped": 0}


def pytest_runtest_logreport(report: Any) -> None:
    if _SUITE_NODE not in report.nodeid:
        return
    if report.when == "call" and report.passed:
        _suite_counts["passed"] += 1
    elif report.skipped:
        _suite_counts["skipped"] += 1


def pytest_terminal_summary(terminalreporter: Any) -> None:
    passed, skipped = _suite_counts["passed"], _suite_counts["skipped"]
    if passed + skipped:
        rate = 100 * passed / (passed + skipped)
        terminalreporter.write_sep(
            "-", f"JSON-Schema-Test-Suite (draft 2020-12): {passed} passed, {skipped} skipped, pass rate {rate:.1f}%"
        )
