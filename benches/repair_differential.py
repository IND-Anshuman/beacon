"""Differential check of the safe-repair contract: beacon vs json_repair.

Runs a deterministic, seeded set of inputs through ``beacon.repair_json`` and,
when installed, the ``json_repair`` package, and checks each against the
contract beacon documents for ``repair_json``:

(a) valid JSON in gives the same value back (and, for beacon, no repairs);
(b) idempotent: repairing the repaired output changes nothing;
(c) deterministic: two runs give the same result.

    python benches/repair_differential.py [--cases 5000] [--seed 0] [--out report.md]

The generator and the mutations are seeded, so a run is reproducible. The
report lists counts per library and the first few counterexamples. It makes no
claim about which repair is "right" for broken input, only about the contract.
"""

from __future__ import annotations

import argparse
import json
import random
import sys
from collections.abc import Callable, Iterator
from typing import Any

import beacon

# Inputs reported upstream as "corrupts valid JSON" shapes: escaped quotes,
# comment-like text and brackets inside strings, unicode, big numbers.
SEEDS = [
    '{"a": "he said \\"hi\\""}',
    '{"url": "http://example.com/a//b"}',
    '{"code": "if (x) { return [1, 2]; }"}',
    '{"text": "/* not a comment */"}',
    '{"k": "line\\nbreak", "t": "\\ttab"}',
    '{"emoji": "\\ud83c\\udf0d", "raw": "🌍"}',
    '{"n": 12345678901234567890123}',
    '{"f": -0.0, "e": 1e-7, "big": 1.5E+300}',
    "[]",
    "{}",
    '[null, true, false, "", 0]',
    '{"nested": {"a": [{"b": {"c": [1, [2, [3]]]}}]}}',
    '"just a string with } and ] inside"',
    '{"key with spaces": "value, with, commas"}',
    '{"q": "\'single\' inside double"}',
]

_WORDS = ["alpha", "beta", "gamma", "δέλτα", "x y", "a,b", "c:d", "{}", "[]", '"q"', "\\", "🌍"]


def _gen_value(rng: random.Random, depth: int = 0) -> Any:
    kind = rng.randrange(8 if depth < 4 else 5)
    if kind == 0:
        return None
    if kind == 1:
        return rng.random() < 0.5
    if kind == 2:
        return rng.randint(-(10**12), 10**12)
    if kind == 3:
        return round(rng.uniform(-1e6, 1e6), rng.randrange(1, 8))
    if kind == 4:
        return "".join(rng.choice(_WORDS) for _ in range(rng.randrange(0, 4)))
    if kind == 5:
        return [_gen_value(rng, depth + 1) for _ in range(rng.randrange(0, 5))]
    return {f"k{i}_{rng.choice(_WORDS)}": _gen_value(rng, depth + 1) for i in range(rng.randrange(0, 5))}


def _dump(rng: random.Random, value: Any) -> str:
    if rng.random() < 0.5:
        return json.dumps(value, ensure_ascii=rng.random() < 0.5, separators=(",", ":"))
    return json.dumps(value, ensure_ascii=False, indent=rng.choice([1, 2, 4]))


def _mutate(rng: random.Random, text: str) -> str:
    """One near-JSON defect of the kind models produce."""
    choice = rng.randrange(7)
    if choice == 0 and len(text) > 1:
        return text[: rng.randrange(1, len(text))]  # truncation
    if choice == 1:
        return text.replace("}", ",}", 1).replace("]", ",]", 1)  # trailing commas
    if choice == 2:
        return text.replace('"', "'")  # single quotes
    if choice == 3:
        return "```json\n" + text + "\n```"  # fenced
    if choice == 4:
        return text.replace(": ", ":/* c */ ", 1)  # comment
    if choice == 5:
        return text.replace("true", "True").replace("null", "None")  # Python literals
    i = rng.randrange(len(text) + 1)
    return text[:i] + rng.choice(["}", "]", ",", ":", '"', "\\", " "]) + text[i:]


def cases(n: int, seed: int) -> Iterator[tuple[str, str]]:
    """Yields (kind, text): kind is "valid" or "mangled"."""
    rng = random.Random(seed)
    for s in SEEDS:
        yield "valid", s
    for _ in range(n):
        text = _dump(rng, _gen_value(rng))
        yield "valid", text
        yield "mangled", _mutate(rng, text)


# Each adapter returns (value, repaired_text, n_repairs or None).
def _beacon(text: str) -> tuple[Any, str, int | None]:
    r = beacon.repair_json(text)
    return r.value, json.dumps(r.value, ensure_ascii=False), len(r.repairs)


def _json_repair() -> Callable[[str], tuple[Any, str, int | None]] | None:
    try:
        import json_repair
    except ImportError:
        return None

    def run(text: str) -> tuple[Any, str, int | None]:
        out = json_repair.repair_json(text)
        return json.loads(out) if out else None, out, None

    return run


def check(name: str, fn: Callable[[str], tuple[Any, str, int | None]], n: int, seed: int) -> dict[str, Any]:
    stats = {"name": name, "valid": 0, "mangled": 0, "a": [], "b": [], "c": [], "errors": 0}
    for kind, text in cases(n, seed):
        stats[kind] += 1
        try:
            value, out, repairs = fn(text)
            again = fn(text)
        except Exception:  # noqa: BLE001 - an error is a result, counted separately
            stats["errors"] += 1
            continue
        if again != (value, out, repairs):
            stats["c"].append(text)
        if kind == "valid":
            if value != json.loads(text) or repairs:
                stats["a"].append(text)
        else:
            try:
                value2, out2, repairs2 = fn(out)
            except Exception:  # noqa: BLE001
                stats["b"].append(text)
                continue
            if value2 != value or out2 != out or repairs2:
                stats["b"].append(text)
    return stats


def report(results: list[dict[str, Any]], n: int, seed: int) -> str:
    lines = [
        f"# repair_json contract: differential run (cases={n}, seed={seed})",
        "",
        "| Library | valid inputs | (a) valid changed | mangled inputs | (b) not idempotent | (c) nondeterministic | raised |",
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    for r in results:
        lines.append(
            f"| {r['name']} | {r['valid']} | {len(r['a'])} | {r['mangled']} | {len(r['b'])} | {len(r['c'])} | {r['errors']} |"
        )
    for r in results:
        for key, label in (("a", "valid JSON changed"), ("b", "not idempotent"), ("c", "nondeterministic")):
            if r[key]:
                lines += ["", f"## {r['name']}: {label} (first 5)", ""]
                lines += [f"- `{json.dumps(t, ensure_ascii=False)[:160]}`" for t in r[key][:5]]
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--cases", type=int, default=5000)
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--out")
    args = ap.parse_args(argv)
    results = [check("beacon", _beacon, args.cases, args.seed)]
    other = _json_repair()
    if other is not None:
        results.append(check("json_repair", other, args.cases, args.seed))
    text = report(results, args.cases, args.seed)
    if args.out:
        with open(args.out, "w", encoding="utf-8") as f:
            f.write(text)
    sys.stdout.write(text)
    b = results[0]
    return 1 if (b["a"] or b["b"] or b["c"]) else 0


if __name__ == "__main__":
    raise SystemExit(main())
