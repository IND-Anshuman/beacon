#!/usr/bin/env python3
"""Size budgets for beacon's packaged artifacts (standard library only).

    check_sizes.py [--slim-npm TGZ] [--slim-wheel WHL] [--full-npm TGZ]

* slim npm tarball (``npm pack`` output, already gzip): <= 150 KB. Gate.
* slim Python wheel: <= 400 KB. Gate.
* full npm tarball: target < 350 KB. Reported only; never fails.

Exits 1 when a gated artifact is over budget.
"""

import argparse
import sys
from pathlib import Path

KB = 1024
SLIM_NPM_BUDGET = 150 * KB  # 153,600 bytes
SLIM_WHEEL_BUDGET = 400 * KB  # 409,600 bytes
FULL_NPM_TARGET = 350 * KB


def _size(path):
    p = Path(path)
    if not p.is_file():
        sys.exit(f"check_sizes: not a file: {path}")
    return p.stat().st_size


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--slim-npm", metavar="TGZ")
    ap.add_argument("--slim-wheel", metavar="WHL")
    ap.add_argument("--full-npm", metavar="TGZ")
    args = ap.parse_args(argv)
    if not (args.slim_npm or args.slim_wheel or args.full_npm):
        ap.error("give at least one artifact")

    failed = False
    for label, path, budget in (
        ("slim npm tarball", args.slim_npm, SLIM_NPM_BUDGET),
        ("slim wheel", args.slim_wheel, SLIM_WHEEL_BUDGET),
    ):
        if not path:
            continue
        size = _size(path)
        ok = size <= budget
        failed |= not ok
        print(f"{'ok  ' if ok else 'FAIL'} {label}: {size:,} bytes (budget {budget:,}) {path}")

    if args.full_npm:
        size = _size(args.full_npm)
        verdict = "target" if size < FULL_NPM_TARGET else "over target"
        print(f"info full npm tarball: {size:,} bytes ({verdict}, target < {FULL_NPM_TARGET:,}) {args.full_npm}")

    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
