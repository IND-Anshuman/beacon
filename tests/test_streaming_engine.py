"""The native streaming engine against its definition.

``streaming_reference`` is the previous pure-Python engine, which re-parses the
whole buffer after every chunk. The native ``StreamParser`` must agree with it
on every update (value, complete, consumed, committed) for any input and any
chunking; the redactor and tool-call detector must produce the same collected
result as their batch blocks. Plus the linear-time guarantee and the
``StreamUpdate`` dataclass contract.
"""

from __future__ import annotations

import dataclasses
import json
import pickle
import time

import pytest
import streaming_reference as ref

import beacon
from beacon import (
    StreamParser,
    StreamRedactor,
    StreamToolCalls,
    StreamUpdate,
    parse_partial,
    parse_tool_calls,
    redact,
    stream_json,
    stream_redact,
    stream_tool_calls,
)

hypothesis = pytest.importorskip("hypothesis")
from hypothesis import given, settings  # noqa: E402
from hypothesis import strategies as st  # noqa: E402

# ---------------------------------------------------------------- JSON: exact agreement


def _assert_same_updates(chunks: list[str]) -> None:
    new, old = StreamParser(), ref.StreamParser()
    for i, chunk in enumerate(chunks):
        a, b = new.feed(chunk), old.feed(chunk)
        assert (a.complete, a.consumed, a.committed) == (b.complete, b.consumed, b.committed), (i, chunks)
        assert a.value == b.value, (i, chunks)
    for _ in range(2):  # close is idempotent on both
        a, b = new.close(), old.close()
        assert (a.complete, a.consumed, a.committed) == (b.complete, b.consumed, b.committed), chunks
        assert a.value == b.value
    assert (new.value, new.complete, new.consumed) == (old.value, old.complete, old.consumed)


def _split(text: str, cuts: list[int]) -> list[str]:
    points = sorted({c % (len(text) + 1) for c in cuts} | {0, len(text)})
    return [text[a:b] for a, b in zip(points, points[1:], strict=False)]


_jtext = st.text(st.characters(codec="utf-8"), max_size=8)
_scalars = (
    st.none()
    | st.booleans()
    | st.integers(min_value=-(10**25), max_value=10**25)
    | st.floats(allow_nan=False, allow_infinity=False)
    | _jtext
)
json_values = st.recursive(
    _scalars,
    lambda children: st.lists(children, max_size=4) | st.dictionaries(_jtext, children, max_size=4),
    max_leaves=20,
)
_junk = st.sampled_from(list('x,]}"\\-.e :[{') + ["tru", "1e999", "\\u12", "\\ud83d"])


@st.composite
def json_like_text(draw) -> str:
    """Serialized JSON (varied spacing), sometimes damaged, sometimes padded."""
    value = draw(json_values)
    indent = draw(st.sampled_from([None, 0, 2]))
    text = json.dumps(value, indent=indent, ensure_ascii=draw(st.booleans()))
    for _ in range(draw(st.integers(0, 3))):
        at = draw(st.integers(0, len(text)))
        cut = draw(st.integers(0, 2))
        text = text[:at] + draw(_junk) + text[at + cut :]
    return draw(st.sampled_from(["", " ", "\n  "])) + text + draw(st.sampled_from(["", " ", "\n", " x"]))


@given(json_like_text(), st.lists(st.integers(min_value=0), max_size=12))
@settings(max_examples=400, deadline=None)
def test_parser_matches_reference_for_any_split(text, cuts) -> None:
    _assert_same_updates(_split(text, cuts))


@given(json_like_text())
@settings(max_examples=150, deadline=None)
def test_parser_matches_reference_char_by_char(text) -> None:
    _assert_same_updates(list(text))


@given(st.text(max_size=60), st.lists(st.integers(min_value=0), max_size=6))
@settings(max_examples=300, deadline=None)
def test_parser_matches_reference_on_arbitrary_text(text, cuts) -> None:
    _assert_same_updates(_split(text, cuts))


@pytest.mark.parametrize(
    "text",
    [
        '{"a": 1, "b": 2, "a": 3}',
        '{"a": 1, "b": 2, "a": "xyz',
        "[[1e999, 2], 3]",
        "[1, 2] x",
        "[1, -x",
        '"\\ud83d\\ude00"',
        '"\\ud83d\\u" x',
        "[" * 600 + "]" * 600,
        "  12 ",
        "nullx",
    ],
)
def test_parser_matches_reference_on_edge_cases(text) -> None:
    _assert_same_updates([text])
    _assert_same_updates(list(text))


@given(json_like_text(), st.lists(st.integers(min_value=0), max_size=8))
@settings(max_examples=300, deadline=None)
def test_any_split_commits_each_item_once(text, cuts) -> None:
    # Independent of the reference engine. Objects with duplicate keys are the
    # documented exception (a member commits with its value when the next began).
    whole = list(stream_json([text]))
    parsed = parse_partial(text).value
    if isinstance(parsed, dict) and len(whole) != len(parsed):
        return
    assert list(stream_json(_split(text, cuts))) == whole


def test_trailing_garbage_does_not_re_emit_the_last_item() -> None:
    # Regression: "[1, 2]" is complete, " x" makes the buffer incomplete again;
    # the old engine moved its cursor back and close() emitted 2 a second time.
    assert list(stream_json(["[1, 2]", " x"])) == [1, 2]
    assert list(stream_json(['{"a": 1}', "junk"])) == [("a", 1)]


def test_update_value_is_the_snapshot_at_that_update() -> None:
    sp = StreamParser()
    first = sp.feed('[1, {"a": "x')
    sp.feed('yz"}, 3')
    sp.close()
    # read late: still the value as of the first update
    assert first.value == parse_partial('[1, {"a": "x').value == [1, {"a": "x"}]
    assert sp.value == [1, {"a": "xyz"}, 3]


# ---------------------------------------------------------------- StreamUpdate contract


def test_stream_update_is_still_a_frozen_dataclass() -> None:
    u = StreamParser().feed("[1, 2")
    assert dataclasses.is_dataclass(u)
    assert [f.name for f in dataclasses.fields(StreamUpdate)] == ["value", "complete", "consumed", "committed"]
    assert u == StreamUpdate([1, 2], False, 5, (1,))
    assert StreamUpdate([1, 2], False, 5, (1,)) == u
    assert repr(u) == "StreamUpdate(value=[1, 2], complete=False, consumed=5, committed=(1,))"
    assert dataclasses.replace(u, committed=()) == StreamUpdate([1, 2], False, 5, ())
    assert pickle.loads(pickle.dumps(u)) == u
    with pytest.raises(dataclasses.FrozenInstanceError):
        u.value = 1  # type: ignore[misc]
    scalar = StreamParser().feed("42")
    assert hash(scalar) == hash(StreamUpdate(42, True, 2, ()))


# ---------------------------------------------------------------- redaction: equals batch

_WORDS = ["hello", "the", "user", "wrote", "please", "contact", "at", "or", "and", "info", "\n", "é"]
_SECRETS = [
    "alice@example.com",
    "bob.smith@test.org",
    "123-45-6789",
    "x@y.io",
    "4111 1111 1111 1111",
    "555-123-4567",
    "10.0.0.1",
    "Bearer abcdefghijklmnopqrstuvwxyz",
    "sk-proj-abcdefghijklmnopqrstuvwxyz0123",
    "Falcon",
    "EMP-123456",
]
_tokens = st.lists(st.sampled_from(_WORDS + _SECRETS), min_size=1, max_size=120)
_OPTIONS = [
    {},
    {"policy": "strict"},
    {"replacement": "<{hash}>"},
    {"patterns": {"employee_id": r"EMP-\d{6}"}, "terms": {"project": ["Falcon"]}},
]


@given(_tokens, st.sampled_from(_OPTIONS), st.sampled_from([64, 100, 1024]), st.lists(st.integers(0), max_size=40))
@settings(max_examples=300, deadline=None)
def test_redaction_equals_batch_across_many_steps(tokens, options, max_len, cuts) -> None:
    text = " ".join(tokens)
    batch = redact(text, **options)
    parts = _split(text, cuts)
    assert "".join(stream_redact(parts, max_secret_len=max_len, **options)) == batch
    assert "".join(stream_redact(list(text), max_secret_len=max_len, **options)) == batch


def test_redaction_is_exact_where_the_old_engine_garbled() -> None:
    # Regression: the previous engine sliced redact(prefix) by length, so when a
    # later, longer prefix redacted differently (overlapping card/phone
    # candidates here) it emitted garbled text ("...11edit_card]EDACTED:phone]").
    text = " ".join((_WORDS + _SECRETS) * 40)
    chunks = [text[i : i + 7] for i in range(0, len(text), 7)]
    out = "".join(stream_redact(chunks))
    assert out == redact(text)
    assert "edit_card]EDACTED" not in out
    assert "".join(ref.stream_redact(chunks)) != redact(text)  # the bug this replaces


def test_redactor_validates_options_eagerly() -> None:
    with pytest.raises(ValueError):
        StreamRedactor(policy="bogus")  # type: ignore[arg-type]
    with pytest.raises(ValueError):
        StreamRedactor(replacement="{oops}")
    with pytest.raises(ValueError):
        StreamRedactor(patterns={"BadLabel": "x"})
    with pytest.raises(TypeError):
        StreamRedactor(max_secret_len=1.5)  # type: ignore[arg-type]
    with pytest.raises(TypeError):
        StreamRedactor(exclude="email")


def test_redactor_holds_back_the_tail_and_reports_progress() -> None:
    r = StreamRedactor(max_secret_len=10)
    assert r.feed("0123456789") == ""  # held: could be the start of a secret
    out = r.feed("abcdefghij" + "klmno")
    assert out == "0123456789abcde"  # 25 chars in, the last 10 still held
    assert repr(r) == "StreamRedactor(buffered=25, finalized=15, closed=False)"
    assert r.close() == "fghijklmno"
    assert r.close() == ""


# ---------------------------------------------------------------- tool calls


_FORMAT_POOLS = [
    ['search(query="rust (lang)", limit=5)', "ping()", "lookup(id=7)"],
    [
        '<tool_call>{"name": "f", "arguments": {"x": 1}}</tool_call>',
        '<tool_call>{"name": "g", "arguments": {"y": [1, 2]}}</tool_call>',
    ],
    ['{"name": "a", "arguments": {"n": 1}}', '{"name": "b", "arguments": {}}'],
    ['<invoke name="get"><parameter name="q">a > b</parameter></invoke>'],
]


@st.composite
def _single_format_stream(draw):
    pool = draw(st.sampled_from(_FORMAT_POOLS))
    calls = draw(st.lists(st.sampled_from(pool), min_size=1, max_size=5))
    joiner = draw(st.sampled_from([" ", "\n", " then (maybe) ", " ok. "]))
    return joiner.join(calls)


@given(_single_format_stream(), st.lists(st.integers(0), max_size=20))
@settings(max_examples=300, deadline=None)
def test_tool_calls_match_batch_and_reference(text, cuts) -> None:
    try:
        batch = parse_tool_calls(text, include_format=True)
    except (beacon.BeaconError, ValueError, TypeError):
        return
    parts = _split(text, cuts)
    got = list(stream_tool_calls(parts, include_format=True))
    assert got == batch == list(ref.stream_tool_calls(parts, include_format=True))


def test_tool_call_repr_and_close() -> None:
    det = StreamToolCalls()
    det.feed("ping(")
    assert det.feed(")") == [{"name": "ping", "arguments": {}}]
    assert repr(det) == "StreamToolCalls(buffered=6, emitted=1, closed=False)"
    assert det.close() == []
    assert det.closed


# ---------------------------------------------------------------- linear time


def _timed(fn) -> float:
    start = time.perf_counter()
    fn()
    return time.perf_counter() - start


def test_long_json_stream_is_fast() -> None:
    # ~370 KB in 8-char chunks: the re-parsing engine needed minutes here.
    text = json.dumps([{"id": i, "name": f"item {i}", "tags": ["a", "b"]} for i in range(7000)])
    chunks = [text[i : i + 8] for i in range(0, len(text), 8)]
    seconds = _timed(lambda: list(stream_json(chunks)))
    assert seconds < 5, f"stream_json took {seconds:.2f}s"
    assert list(stream_json(chunks)) == json.loads(text)


def test_long_redaction_stream_is_fast() -> None:
    text = "hello world contact bob@example.com or 555-123-4567. " * 4000  # ~210 KB
    chunks = [text[i : i + 16] for i in range(0, len(text), 16)]
    seconds = _timed(lambda: "".join(stream_redact(chunks)))
    assert seconds < 5, f"stream_redact took {seconds:.2f}s"
    assert "".join(stream_redact(chunks)) == redact(text)


def test_long_prose_tool_call_stream_is_fast() -> None:
    text = "The model is thinking about the answer, step by step. " * 3000 + 'search(query="rust")'
    chunks = [text[i : i + 4] for i in range(0, len(text), 4)]
    seconds = _timed(lambda: list(stream_tool_calls(chunks)))
    assert seconds < 5, f"stream_tool_calls took {seconds:.2f}s"
    assert list(stream_tool_calls(chunks)) == [{"name": "search", "arguments": {"query": "rust"}}]
