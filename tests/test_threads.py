"""Threaded use of the native calls that release the GIL.

``redact`` runs detached, so concurrent calls must return what serial calls return.
``StreamRedactor.feed`` keeps the GIL (its borrow of the stream is held across the
call), so concurrent feeds on one stream must not raise and must emit the same
characters as serial feeding.
"""

from __future__ import annotations

import threading
from collections import Counter

from beacon import redact
from beacon.streaming import StreamRedactor

THREADS = 4
INPUT_BYTES = 100 * 1024


def _input(i: int) -> str:
    unit = f"user{i}@example{i}.com card 4111 1111 1111 1111 call 555-123-{i:04d} ok. "
    text = unit * (INPUT_BYTES // len(unit) + 1)
    return text[:INPUT_BYTES]


def test_threaded_redact_matches_serial() -> None:
    inputs = [_input(i) for i in range(THREADS)]
    serial = [redact(text) for text in inputs]
    assert all("@example" not in out for out in serial)

    results: list[str | None] = [None] * THREADS
    barrier = threading.Barrier(THREADS)

    def worker(i: int) -> None:
        barrier.wait()
        results[i] = redact(inputs[i])

    threads = [threading.Thread(target=worker, args=(i,)) for i in range(THREADS)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()

    assert results == serial


def test_concurrent_feed_on_one_redact_stream_does_not_raise() -> None:
    # Every chunk is the same text, so the stream content is identical whatever the
    # interleaving. The output is compared by character count, which does not depend
    # on which thread receives which piece.
    chunk = "mail alice@example.com or 555-123-4567 now "
    per_thread = 1000
    barrier = threading.Barrier(2)
    pieces: list[str] = []
    lock = threading.Lock()
    errors: list[BaseException] = []
    stream = StreamRedactor()

    def worker() -> None:
        barrier.wait()
        try:
            for _ in range(per_thread):
                out = stream.feed(chunk)
                with lock:
                    pieces.append(out)
        except BaseException as exc:  # noqa: BLE001 - collected and asserted below
            errors.append(exc)

    threads = [threading.Thread(target=worker) for _ in range(2)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()

    assert errors == []
    pieces.append(stream.close())

    serial_stream = StreamRedactor()
    serial = "".join(serial_stream.feed(chunk) for _ in range(2 * per_thread)) + serial_stream.close()
    assert Counter("".join(pieces)) == Counter(serial)
    assert "alice@example.com" not in serial
