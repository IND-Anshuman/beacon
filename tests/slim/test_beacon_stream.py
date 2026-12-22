"""The slim ``beacon-stream`` package: the engine only, no blocks."""

from __future__ import annotations

import json
import pickle
import threading
from pathlib import Path

import pytest

import beacon_stream

CORPUS_PATH = Path(__file__).resolve().parent.parent / "conformance" / "corpus.json"
ENGINE_FNS = {"extractJson", "repairJson", "parsePartial", "parseToolCalls", "streamJson", "streamToolCalls"}

PUBLIC_API = [
    "BeaconError",
    "Extraction",
    "MalformedOutputError",
    "NoJSONFoundError",
    "NoToolCallFoundError",
    "PartialResult",
    "Repair",
    "RepairResult",
    "StreamParser",
    "StreamToolCalls",
    "StreamUpdate",
    "ToolCall",
    "ToolCallAccumulator",
    "__version__",
    "extract_json",
    "extract_json_detailed",
    "parse_partial",
    "parse_tool_call",
    "parse_tool_calls",
    "repair_json",
    "stream_json",
    "stream_tool_calls",
]


def test_public_api() -> None:
    assert sorted(beacon_stream.__all__) == sorted(PUBLIC_API)
    for name in PUBLIC_API:
        assert hasattr(beacon_stream, name), name


def _dispatch(canon):  # type: ignore[no-untyped-def]
    bs = beacon_stream

    def repair(text: str) -> str:
        r = bs.repair_json(text)
        return canon(
            {
                "value": r.value,
                "repairs": [{"kind": x.kind, "at": x.at, "detail": x.detail} for x in r.repairs],
                "incomplete": r.incomplete,
            }
        )

    def partial(text: str) -> str:
        p = bs.parse_partial(text)
        return canon({"value": p.value, "complete": p.complete, "consumed": p.consumed, "in_progress": list(p.in_progress)})

    def stream_json(chunks: list[str]) -> str:
        parser = bs.StreamParser()
        steps = [parser.feed(c) for c in chunks] + [parser.close()]
        return canon(
            [
                {
                    "complete": u.complete,
                    "consumed": u.consumed,
                    "committed": [list(m) if isinstance(m, tuple) else m for m in u.committed],
                    "value": u.value,
                }
                for u in steps
            ]
        )

    def stream_tool_calls(chunks: list[str], include_format: bool) -> str:
        det = bs.StreamToolCalls(include_format=include_format)
        return canon([det.feed(c) for c in chunks] + [det.close()])

    return {
        "extractJson": lambda a: canon(bs.extract_json(a[0], select=a[1], kind=a[2], required=a[3])),
        "repairJson": lambda a: repair(a[0]),
        "parsePartial": lambda a: partial(a[0]),
        "parseToolCalls": lambda a: canon(bs.parse_tool_calls(a[0], include_format=a[1])),
        "streamJson": lambda a: stream_json(a[0]),
        "streamToolCalls": lambda a: stream_tool_calls(a[0], a[1]),
    }


def test_matches_corpus() -> None:
    beacon = pytest.importorskip("beacon")
    dispatch = _dispatch(beacon._beacon_native.to_canonical_json)
    cases = [c for c in json.loads(CORPUS_PATH.read_text(encoding="utf-8"))["cases"] if c["fn"] in ENGINE_FNS]
    assert {c["fn"] for c in cases} == ENGINE_FNS
    for case in cases:
        try:
            actual = dispatch[case["fn"]](case["args"])
        except beacon_stream.MalformedOutputError as e:
            actual = f"<error:{e.code}>"
        assert actual == case["expected"], case["id"]


def test_errors() -> None:
    with pytest.raises(beacon_stream.NoJSONFoundError) as info:
        beacon_stream.extract_json("x")
    err = info.value
    assert err.code == "json.not_found"
    assert isinstance(err, beacon_stream.MalformedOutputError)
    assert isinstance(err, ValueError)
    back = pickle.loads(pickle.dumps(err))
    assert type(back) is beacon_stream.NoJSONFoundError
    assert back.code == err.code
    assert back.position == err.position
    assert str(back) == str(err)


def test_no_blocks() -> None:
    assert not hasattr(beacon_stream._native, "redact")
    assert not hasattr(beacon_stream._native, "validate_schema")


def test_version_matches_native() -> None:
    assert beacon_stream.__version__ == beacon_stream._native.VERSION


# Two threads share one stream object. Every chunk is the same character (or the same
# whole tool call), so the stream content is identical whatever the interleaving and
# the assertions do not depend on thread order.
THREADS = 2
CHUNKS_PER_THREAD = 2000


def _feed_concurrently(feed) -> list[BaseException]:  # type: ignore[no-untyped-def]
    barrier = threading.Barrier(THREADS)
    errors: list[BaseException] = []

    def worker() -> None:
        barrier.wait()
        try:
            for _ in range(CHUNKS_PER_THREAD):
                feed()
        except BaseException as exc:  # noqa: BLE001 - collected and asserted below
            errors.append(exc)

    threads = [threading.Thread(target=worker) for _ in range(THREADS)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    return errors


def test_concurrent_feed_on_one_stream_parser_does_not_raise() -> None:
    parser = beacon_stream.StreamParser()
    parser.feed('"')
    errors = _feed_concurrently(lambda: parser.feed("a"))
    assert errors == []
    update = parser.feed('"')
    assert update.complete
    assert update.value == "a" * (THREADS * CHUNKS_PER_THREAD)


def test_concurrent_feed_on_one_stream_tool_calls_does_not_raise() -> None:
    call = '<tool_call>{"name": "ping", "arguments": {}}</tool_call>'
    stream = beacon_stream.StreamToolCalls(include_format=False)
    collected: list[list[dict]] = []
    lock = threading.Lock()

    def feed_one() -> None:
        calls = stream.feed(call)
        with lock:
            collected.append(calls)

    errors = _feed_concurrently(feed_one)
    assert errors == []
    serial = beacon_stream.StreamToolCalls(include_format=False)
    expected = [serial.feed(call) for _ in range(THREADS * CHUNKS_PER_THREAD)]
    assert sorted(map(repr, collected)) == sorted(map(repr, expected))
    assert stream.close() == []
