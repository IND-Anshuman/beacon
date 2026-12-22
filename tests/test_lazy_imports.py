"""`import beacon` must not load the optional submodules (PEP 562 lazy attributes)."""

from __future__ import annotations

import subprocess
import sys

import pytest


def _run(code: str) -> str:
    out = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, check=True)
    return out.stdout.strip()


def test_import_does_not_load_ledger_or_aio():
    code = 'import beacon, sys; print("beacon.ledger" in sys.modules, "beacon.aio" in sys.modules)'
    assert _run(code) == "False False"


def test_import_does_not_load_other_optional_modules():
    code = (
        "import beacon, sys; "
        'print([m for m in ("beacon.retry", "beacon.snapshots", "beacon.replay", "beacon.integrations") '
        "if m in sys.modules])"
    )
    assert _run(code) == "[]"


def test_lazy_names_resolve():
    code = (
        "from beacon import Ledger, aio, RetryPolicy, retry, verify; import sys, beacon; "
        'print(Ledger.__module__, aio.__name__, RetryPolicy.__module__, "beacon.ledger" in sys.modules, '
        "beacon.snapshots.__name__, beacon.replay.__name__, beacon.integrations.__name__)"
    )
    assert _run(code) == (
        "beacon.ledger beacon.aio beacon.retry True beacon.snapshots beacon.replay beacon.integrations"
    )


def test_dir_and_all_unchanged():
    import beacon

    assert set(beacon.__all__) <= set(dir(beacon))
    assert dir(beacon) == sorted(dir(beacon))
    for name in beacon.__all__:
        assert getattr(beacon, name) is not None


def test_unknown_attribute_raises_attribute_error():
    import beacon

    with pytest.raises(AttributeError, match="no attribute 'nope'"):
        beacon.nope  # noqa: B018
