"""Fails when a criterion bench got more than THRESHOLD percent slower.

    python benches/bench_gate.py [--criterion-dir target/criterion]
                                 [--base base] [--head head] [--threshold 25]
                                 [--candidates-out FILE | --only-from FILE]

Compares the median of every benchmark saved under both baselines
(``cargo bench -- --save-baseline <name>``). ``critcmp base head`` prints the
same comparison, but it has no failing exit status, so CI runs this as the
gate (.github/workflows/bench.yml).

Shared CI runners are noisy, so the gate runs in two passes:

1. ``--candidates-out FILE``: lists benches over the threshold in FILE (one
   full id per line) and exits 0. The workflow re-runs only those benches.
2. ``--only-from FILE``: gates only the ids in FILE and fails if they are
   still over the threshold.

Without either option it is a single strict pass. Benches ending in ``/1MB``
are informational: printed, never failing (they include quadratic paths
parked for 2.2). Benches without a base (new in the PR) are listed and never
fail; benches only in the base (deleted or renamed) are reported as warnings.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path


def medians(criterion_dir: Path, baseline: str) -> dict[str, float]:
    """``{full_id: median ns}`` for every benchmark saved under ``baseline``."""
    out: dict[str, float] = {}
    for estimates in criterion_dir.glob(f"**/{baseline}/estimates.json"):
        info = json.loads((estimates.parent / "benchmark.json").read_text(encoding="utf-8"))
        out[info["full_id"]] = json.loads(estimates.read_text(encoding="utf-8"))["median"]["point_estimate"]
    return out


def fmt_ns(ns: float) -> str:
    for unit, scale in (("s", 1e9), ("ms", 1e6), ("us", 1e3)):
        if ns >= scale:
            return f"{ns / scale:.3f} {unit}"
    return f"{ns:.1f} ns"


INFORMATIONAL_SUFFIXES = ("/1MB",)

PASS, FAIL, INFO, NEW = "pass", "fail", "info", "new"


def classify(name: str, base_ns: float | None, head_ns: float, threshold: float) -> tuple[str, float | None]:
    """Decide one bench: ``(status, percent change)``.

    ``fail`` only for a non-informational bench more than ``threshold`` percent
    slower. ``info`` is an informational bench (over or under the threshold).
    ``new`` has no base.
    """
    if base_ns is None or base_ns <= 0:
        return NEW, None
    change = (head_ns / base_ns - 1) * 100
    if name.endswith(INFORMATIONAL_SUFFIXES):
        return INFO, change
    return (FAIL if change > threshold else PASS), change


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--criterion-dir", type=Path, default=Path("target/criterion"))
    parser.add_argument("--base", default="base")
    parser.add_argument("--head", default="head")
    parser.add_argument("--threshold", type=float, default=25.0, help="percent slower that fails (default 25)")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--candidates-out", type=Path, help="write ids over the threshold to FILE and exit 0 (first pass)")
    mode.add_argument("--only-from", type=Path, help="gate only the ids listed in FILE (second pass)")
    args = parser.parse_args()

    base = medians(args.criterion_dir, args.base)
    head = medians(args.criterion_dir, args.head)
    if not head:
        print(f"no benchmarks saved under baseline {args.head!r} in {args.criterion_dir}", file=sys.stderr)
        return 1

    names = sorted(head)
    if args.only_from is not None:
        wanted = {line.strip() for line in args.only_from.read_text(encoding="utf-8").splitlines() if line.strip()}
        names = [n for n in names if n in wanted]

    failed = []
    print(f"{'benchmark':<40} {args.base + ' (median)':>16} {args.head + ' (median)':>16} {'change':>9}")
    for name in names:
        status, change = classify(name, base.get(name), head[name], args.threshold)
        if status == NEW:
            print(f"{name:<40} {'(new)':>16} {fmt_ns(head[name]):>16} {'':>9}")
            continue
        note = {FAIL: "  REGRESSED", INFO: "  (informational)"}.get(status, "")
        if status == INFO and change > args.threshold:
            note = "  (informational, over threshold)"
        print(f"{name:<40} {fmt_ns(base[name]):>16} {fmt_ns(head[name]):>16} {change:>+8.1f}%{note}")
        if status == FAIL:
            failed.append(name)

    if args.only_from is None:
        for name in sorted(set(base) - set(head)):
            print(f"warning: bench {name!r} is in the base but not in the head (deleted or renamed)", file=sys.stderr)

    if args.candidates_out is not None:
        args.candidates_out.write_text("".join(f"{n}\n" for n in failed), encoding="utf-8")
        if failed:
            print(f"\n{len(failed)} bench(es) over {args.threshold:g}% on the first pass, will re-run: {', '.join(failed)}")
        else:
            print(f"\nno bench more than {args.threshold:g}% slower")
        return 0
    if failed:
        print(f"\n{len(failed)} bench(es) more than {args.threshold:g}% slower: {', '.join(failed)}")
        return 1
    print(f"\nno bench more than {args.threshold:g}% slower")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
