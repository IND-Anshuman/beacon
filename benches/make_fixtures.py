"""Writes the inputs for the criterion benches in crates/beacon-core/benches.

    python benches/make_fixtures.py [--out benches/fixtures]

Every file comes in three sizes (1KB, 100KB, 1MB: at most 1024, 102400 and
1048576 bytes). The output is byte-identical on every machine and Python
version: it uses the standard library only, and every "random" choice comes
from a fixed-seed xorshift generator (no clock, no ``random`` module). The
files are not committed (benches/fixtures/ is git-ignored); run this before
``cargo bench -p beacon-core``. CI does the same in .github/workflows/bench.yml.

Files, per size:

* ``records_<size>.json``: a JSON array of user records (stream_json,
  validate, CompiledSchema.validate). ``schema.json`` validates every record.
* ``extract_<size>.txt``: prose around a fenced JSON object (extract_json).
* ``repair_<size>.txt``: near-JSON with unquoted keys, single quotes, Python
  literals, trailing commas and comments (repair_json).
* ``partial_<size>.txt``: a records array cut off mid-string (parse_partial).
* ``tool_calls_<size>.txt``: prose with Hermes ``<tool_call>`` blocks
  (parse_tool_calls, stream_tool_calls).
* ``redact_<size>.txt``: prose with emails, phone numbers, SSNs, card numbers
  and API keys (redact).
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path

SIZES = {"1KB": 1024, "100KB": 100 * 1024, "1MB": 1024 * 1024}
SEED = 0x9E3779B97F4A7C15
MASK = (1 << 64) - 1

WORDS = (
    "the model returned a result for the user and then asked whether the plan should be "
    "renewed before the end of the month because billing had changed twice"
).split()
CITIES = ["London", "Paris", "Berlin", "Lisbon", "Oslo", "Madrid", "Rome", "Vienna"]
ROLES = ["admin", "user", "guest"]
TAGS = ["alpha", "beta", "gamma", "delta", "eps"]
TOOLS = ["search", "get_weather", "lookup_order", "send_email", "create_ticket"]

SCHEMA = {
    "type": "array",
    "items": {
        "type": "object",
        "properties": {
            "id": {"type": "integer", "minimum": 1},
            "name": {"type": "string", "minLength": 1, "maxLength": 40},
            "email": {"type": "string", "pattern": "^[^@\\s]+@[^@\\s]+\\.[a-z]{2,}$"},
            "code": {"type": "string", "pattern": "^[A-Z]{3}-[0-9]{4}$"},
            "active": {"type": "boolean"},
            "score": {"type": "number", "minimum": 0, "maximum": 100},
            "tags": {"type": "array", "items": {"type": "string"}, "maxItems": 8},
            "role": {"enum": ROLES},
            "note": {"type": ["string", "null"]},
            "address": {
                "type": "object",
                "properties": {"city": {"type": "string"}, "zip": {"type": "string"}},
                "required": ["city"],
            },
        },
        "required": ["id", "name", "email"],
    },
}


class Rng:
    """xorshift64: the same sequence on every platform and Python version."""

    def __init__(self, seed: int) -> None:
        self.state = seed & MASK

    def next(self) -> int:
        x = self.state
        x ^= (x << 13) & MASK
        x ^= x >> 7
        x ^= (x << 17) & MASK
        self.state = x
        return x

    def below(self, n: int) -> int:
        return self.next() % n

    def pick(self, items: list[str] | tuple[str, ...]) -> str:
        return items[self.below(len(items))]

    def words(self, n: int) -> str:
        return " ".join(self.pick(WORDS) for _ in range(n))


def record(rng: Rng, i: int) -> dict:
    letters = "".join(chr(ord("A") + rng.below(26)) for _ in range(3))
    return {
        "id": i,
        "name": f"user {i}",
        "email": f"user{i}@example.com",
        "code": f"{letters}-{rng.below(10000):04d}",
        "active": rng.below(2) == 0,
        "score": rng.below(1001) / 10,
        "tags": [rng.pick(TAGS) for _ in range(rng.below(4))],
        "role": rng.pick(ROLES),
        "note": None if rng.below(3) == 0 else rng.words(1 + rng.below(4)),
        "address": {"city": rng.pick(CITIES), "zip": f"{rng.below(100000):05d}"},
    }


def fill(limit: int, head: str, tail: str, sep: str, item) -> str:
    """``head + item(0) + sep + item(1) ... + tail``, as many items as fit."""
    parts: list[str] = []
    size = len(head) + len(tail)
    i = 0
    while True:
        piece = item(i)
        extra = len(piece) + (len(sep) if parts else 0)
        if size + extra > limit:
            break
        parts.append(piece)
        size += extra
        i += 1
    return head + sep.join(parts) + tail


def records_json(limit: int) -> str:
    rng = Rng(SEED)
    return fill(limit, "[", "]", ", ", lambda i: json.dumps(record(rng, i + 1)))


def extract_text(limit: int) -> str:
    rng = Rng(SEED ^ 1)
    head = 'Sure! Here is the data you asked for.\n\n```json\n{"records": ['
    tail = "]}\n```\n\nLet me know if you need anything else.\n"
    return fill(limit, head, tail, ", ", lambda i: json.dumps(record(rng, i + 1)))


def near_json(rng: Rng, i: int) -> str:
    r = record(rng, i)
    tags = "".join(f"'{t}', " for t in r["tags"]).rstrip()  # trailing comma when non-empty
    note = "None" if r["note"] is None else f"'{r['note']}'"
    comment = f"// record {i}\n" if i % 10 == 0 else ""
    return (
        f"{comment}{{id: {r['id']}, 'name': '{r['name']}', email: \"{r['email']}\", code: '{r['code']}', "
        f"active: {'True' if r['active'] else 'False'}, score: {r['score']}, tags: [{tags}], "
        f"role: '{r['role']}', note: {note}, address: {{city: '{r['address']['city']}', "
        f"zip: '{r['address']['zip']}',}},}}"
    )


def repair_text(limit: int) -> str:
    rng = Rng(SEED ^ 2)
    return fill(limit, "[", ",]", ",\n", lambda i: near_json(rng, i + 1))


def partial_text(limit: int) -> str:
    """A records array cut mid-string, as a response hitting a token limit."""
    rng = Rng(SEED ^ 3)
    text = fill(limit + 4096, "[", "]", ", ", lambda i: json.dumps(record(rng, i + 1)))
    cut = text.rfind('"name": "user', 0, limit) + len('"name": "us')
    return text[:cut]


def tool_call(rng: Rng, i: int) -> str:
    name = rng.pick(TOOLS)
    args = {"query": rng.words(2 + rng.below(3)), "limit": 1 + rng.below(20), "id": i}
    if rng.below(2) == 0:
        args["filters"] = {"tags": [rng.pick(TAGS) for _ in range(1 + rng.below(3))], "active": True}
    call = json.dumps({"name": name, "arguments": args})
    return f"{rng.words(4 + rng.below(8)).capitalize()}.\n<tool_call>{call}</tool_call>\n"


def tool_call_text(limit: int) -> str:
    rng = Rng(SEED ^ 4)
    return fill(limit, "", "", "", lambda i: tool_call(rng, i + 1))


def sensitive(rng: Rng, i: int) -> str:
    kind = rng.below(6)
    if kind == 0:
        return f"user{i}@example.com"
    if kind == 1:
        return f"555-{100 + rng.below(900)}-{1000 + rng.below(9000)}"
    if kind == 2:
        return f"{100 + rng.below(500)}-{10 + rng.below(90)}-{1000 + rng.below(9000)}"
    if kind == 3:
        return "4111 1111 1111 1111"
    if kind == 4:
        return "sk-proj-" + "".join(rng.pick("abcdefghijklmnopqrstuvwxyz0123456789") for _ in range(32))
    return "AKIA" + "".join(rng.pick("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567") for _ in range(16))


def redact_sentence(rng: Rng, i: int) -> str:
    words = rng.words(6 + rng.below(10)).capitalize()
    if rng.below(3) == 0:
        return words + ". "
    return f"{words} {sensitive(rng, i)} {rng.words(2 + rng.below(4))}. "


def redact_text(limit: int) -> str:
    rng = Rng(SEED ^ 5)
    return fill(limit, "", "", "", lambda i: redact_sentence(rng, i + 1))


GENERATORS = {
    "records": ("json", records_json),
    "extract": ("txt", extract_text),
    "repair": ("txt", repair_text),
    "partial": ("txt", partial_text),
    "tool_calls": ("txt", tool_call_text),
    "redact": ("txt", redact_text),
}


def write(path: Path, text: str) -> None:
    data = text.encode("ascii")  # ASCII only: byte offsets are char offsets
    if not path.exists() or path.read_bytes() != data:
        path.write_bytes(data)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=Path(__file__).resolve().parent / "fixtures")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    write(args.out / "schema.json", json.dumps(SCHEMA, indent=2) + "\n")
    for name, (ext, make) in GENERATORS.items():
        for label, limit in SIZES.items():
            text = make(limit)
            assert len(text) <= limit, (name, label, len(text))
            write(args.out / f"{name}_{label}.{ext}", text)
            print(f"{name}_{label}.{ext}: {len(text)} bytes")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
