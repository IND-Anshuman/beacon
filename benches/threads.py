"""Measures GIL release: 4 threads x `beacon.redact` over 1 MB vs the same calls in series.

    python benches/threads.py [--threads 4] [--repeat 3]

Not a CI gate: shared runners are too noisy. Expect a speedup of about 1.5x or
more on a machine with 4 or more cores.
"""

from __future__ import annotations

import argparse
import os
import time
from concurrent.futures import ThreadPoolExecutor

import beacon

UNIT = "Contact jane.doe@example.com or call 555-123-4567 about the invoice for order 12345. "


def make_text(size: int = 1_000_000) -> str:
    return (UNIT * (size // len(UNIT) + 1))[:size]


def best_of(fn, repeat: int) -> float:
    best = float("inf")
    for _ in range(repeat):
        t0 = time.perf_counter()
        fn()
        best = min(best, time.perf_counter() - t0)
    return best


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--threads", type=int, default=4)
    ap.add_argument("--repeat", type=int, default=3)
    args = ap.parse_args()

    text = make_text()
    beacon.redact(text[:1000])  # warm up

    def serial() -> None:
        for _ in range(args.threads):
            beacon.redact(text)

    def threaded() -> None:
        with ThreadPoolExecutor(args.threads) as pool:
            list(pool.map(lambda _: beacon.redact(text), range(args.threads)))

    s = best_of(serial, args.repeat)
    t = best_of(threaded, args.repeat)
    print(f"cores: {os.cpu_count()}  threads: {args.threads}  input: {len(text)} chars")
    print(f"serial   {s * 1000:8.1f} ms")
    print(f"threaded {t * 1000:8.1f} ms")
    print(f"speedup  {s / t:8.2f}x")


if __name__ == "__main__":
    main()
