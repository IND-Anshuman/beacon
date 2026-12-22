"""Fails when `import beacon` takes longer than --max-ms.

    python benches/import_time.py --max-ms 40 [--runs 5]

Runs ``python -X importtime -c "import beacon"`` in fresh processes and takes
the median of the cumulative time of the ``beacon`` line. Prints the five
slowest cumulative contributors of the median run so a failure is actionable.
"""

from __future__ import annotations

import argparse
import statistics
import subprocess
import sys


def one_run() -> tuple[float, list[tuple[float, str]]]:
    proc = subprocess.run(
        [sys.executable, "-X", "importtime", "-c", "import beacon"],
        capture_output=True,
        text=True,
        check=True,
    )
    total = None
    rows: list[tuple[float, str]] = []
    for line in proc.stderr.splitlines():
        # "import time: self [us] | cumulative | imported package"
        parts = line.split("|")
        if len(parts) != 3 or not line.startswith("import time:"):
            continue
        try:
            cumulative = int(parts[1].strip()) / 1000.0
        except ValueError:
            continue
        name = parts[2].strip()
        rows.append((cumulative, name))
        if name == "beacon":
            total = cumulative
    if total is None:
        raise SystemExit("could not find the 'beacon' line in -X importtime output")
    return total, rows


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--max-ms", type=float, required=True)
    ap.add_argument("--runs", type=int, default=5)
    args = ap.parse_args()

    runs = [one_run() for _ in range(args.runs)]
    times = sorted(t for t, _ in runs)
    median = statistics.median(times)
    print(f"import beacon: median {median:.1f} ms over {args.runs} runs (min {times[0]:.1f}, max {times[-1]:.1f})")
    nearest = min(runs, key=lambda r: abs(r[0] - median))
    print("top 5 cumulative contributors (median run):")
    for cumulative, name in sorted(nearest[1], reverse=True)[:5]:
        print(f"  {cumulative:8.1f} ms  {name}")
    if median > args.max_ms:
        print(f"FAIL: median {median:.1f} ms exceeds {args.max_ms:.1f} ms")
        return 1
    print(f"OK: within {args.max_ms:.1f} ms")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
