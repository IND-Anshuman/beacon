"""Produce the determinism report: run the golden corpus through every available
binding, record what matched and the environment, and write a JSON report.

    python tests/conformance/report.py            # write the report
    python tests/conformance/report.py --check    # CI gate: verify, write nothing

Writes ``tests/conformance/determinism-report.json`` and prints a short summary.
The report says what was tested (cases, blocks), across which languages and
platform, with the core version — the reproducible attestation behind the
cross-language determinism claim on the docs site.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import platform
import shutil
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))  # make tests/ importable

import conformance_cases as cc  # noqa: E402

import beacon  # noqa: E402
from beacon import _beacon_native as _native  # noqa: E402

_ROOT = Path(__file__).resolve().parent.parent.parent
_RUNNER = Path(__file__).resolve().parent.parent / "js" / "parity_runner.mjs"
_REPORT_PATH = Path(__file__).resolve().parent / "determinism-report.json"


def _python_results(cases: list[dict]) -> dict[str, str]:
    return {c["id"]: cc.run_case(c) for c in cases}


# -- C ABI (beacon-ffi), loaded via ctypes if the shared library is built -------

def _str(v) -> ctypes.c_char_p:
    return ctypes.c_char_p(v.encode("utf-8"))


def _optstr(v) -> ctypes.c_char_p:
    return ctypes.c_char_p(v.encode("utf-8") if v is not None else None)


def _flag(v) -> ctypes.c_int:
    return ctypes.c_int(1 if v else 0)


def _size(v) -> ctypes.c_size_t:
    return ctypes.c_size_t(int(v))


# op -> (C function, per-argument ctypes converters) — mirrors beacon.h
_FFI_SIG: dict[str, tuple[str, list]] = {
    "extractJson": ("beacon_extract_json", [_str, _str, _str, _flag]),
    "repairJson": ("beacon_repair_json", [_str]),
    "parsePartial": ("beacon_parse_partial", [_str]),
    "parseToolCalls": ("beacon_parse_tool_calls", [_str, _flag]),
    "schemaErrors": ("beacon_schema_errors", [_str, _str]),
    "schemaErrorsDialect": ("beacon_schema_errors_dialect", [_str, _str, _str]),
    "normalize": ("beacon_normalize", [_str, _optstr, _flag, _flag, _flag, _flag, _flag, _flag, _flag]),
    "hashContent": ("beacon_hash_content", [_str, _size]),
    "cacheKey": ("beacon_cache_key", [_str, _size]),
    "redact": ("beacon_redact", [_str, _str, _str]),
    "detectPii": ("beacon_detect_pii", [_str, _str]),
    "template": ("beacon_template", [_str, _str, _str, _flag]),
    "templateVariables": ("beacon_template_variables", [_str]),
    "extractCitations": ("beacon_extract_citations", [_str, _str]),
    "detectInjection": ("beacon_detect_injection", [_str, _str]),
    "scanArguments": ("beacon_scan_arguments", [_str, _str]),
}


def _ffi_take(lib, ptr) -> str:
    if not ptr:
        raise RuntimeError("C ABI returned NULL")
    out = ctypes.cast(ptr, ctypes.c_char_p).value.decode("utf-8")
    lib.beacon_string_free(ptr)
    return out


def _ffi_stream(lib, fn: str, args: list) -> str:
    """Drive a stream handle; assemble the transcript from the C ABI's own output."""
    for name in (
        "beacon_json_stream_new", "beacon_json_stream_feed", "beacon_json_stream_close",
        "beacon_json_stream_value_at", "beacon_redact_stream_new", "beacon_redact_stream_feed",
        "beacon_redact_stream_close", "beacon_tool_call_stream_new", "beacon_tool_call_stream_feed",
        "beacon_tool_call_stream_close",
    ):
        getattr(lib, name).restype = ctypes.c_void_p
    for name in ("beacon_json_stream_free", "beacon_redact_stream_free", "beacon_tool_call_stream_free"):
        getattr(lib, name).argtypes = [ctypes.c_void_p]
    lib.beacon_json_stream_feed.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
    lib.beacon_redact_stream_feed.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
    lib.beacon_tool_call_stream_feed.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
    for name in ("beacon_json_stream_close", "beacon_redact_stream_close", "beacon_tool_call_stream_close"):
        getattr(lib, name).argtypes = [ctypes.c_void_p]
    lib.beacon_json_stream_value_at.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
    lib.beacon_redact_stream_new.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_size_t]
    lib.beacon_tool_call_stream_new.argtypes = [ctypes.c_int]

    if fn == "toolCallAccumulate":
        return _ffi_accumulate(lib, args[0], args[1])
    chunks = [c.encode("utf-8") for c in args[0]]
    if fn == "streamJson":
        s = lib.beacon_json_stream_new()

        def step(update: str) -> str:
            at = update.rindex(', "buffered": ')
            buffered = int(update[at + 14 : -1])
            value = _ffi_take(lib, lib.beacon_json_stream_value_at(s, buffered))
            return f'{update[:at]}, "value": {value}}}'

        steps = [step(_ffi_take(lib, lib.beacon_json_stream_feed(s, c))) for c in chunks]
        steps.append(step(_ffi_take(lib, lib.beacon_json_stream_close(s))))
        lib.beacon_json_stream_free(s)
    elif fn == "streamRedact":
        s = lib.beacon_redact_stream_new(args[1].encode("utf-8"), args[2].encode("utf-8"), int(args[3]))
        pieces = [_ffi_take(lib, lib.beacon_redact_stream_feed(s, c)) for c in chunks]
        pieces.append(_ffi_take(lib, lib.beacon_redact_stream_close(s)))
        lib.beacon_redact_stream_free(s)
        return _native.to_canonical_json(pieces)  # strings round-trip exactly
    else:
        s = lib.beacon_tool_call_stream_new(1 if args[1] else 0)
        steps = [_ffi_take(lib, lib.beacon_tool_call_stream_feed(s, c)) for c in chunks]
        steps.append(_ffi_take(lib, lib.beacon_tool_call_stream_close(s)))
        lib.beacon_tool_call_stream_free(s)
    return "[" + ", ".join(steps) + "]"


def _ffi_accumulate(lib, provider: str, events: list[str]) -> str:
    """Drive a tool-call accumulator: per push, then finish, what completed (or
    the error code) and partial(), from the C ABI's own output."""
    for name in (
        "beacon_tool_call_accumulator_new", "beacon_tool_call_accumulator_push",
        "beacon_tool_call_accumulator_partial", "beacon_tool_call_accumulator_finish",
    ):
        getattr(lib, name).restype = ctypes.c_void_p
    lib.beacon_tool_call_accumulator_new.argtypes = [ctypes.c_char_p]
    lib.beacon_tool_call_accumulator_push.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
    lib.beacon_tool_call_accumulator_partial.argtypes = [ctypes.c_void_p]
    lib.beacon_tool_call_accumulator_finish.argtypes = [ctypes.c_void_p]
    lib.beacon_tool_call_accumulator_free.argtypes = [ctypes.c_void_p]
    lib.beacon_last_error_code.restype = ctypes.c_char_p

    acc = lib.beacon_tool_call_accumulator_new(provider.encode("utf-8"))
    if not acc:
        raise RuntimeError("C ABI returned NULL")

    def step(ptr) -> str:
        if ptr:
            head = f'"completed": {_ffi_take(lib, ptr)}'
        else:
            head = f'"error": {_native.to_canonical_json(lib.beacon_last_error_code().decode("utf-8"))}'
        return f'{{{head}, "partial": {_ffi_take(lib, lib.beacon_tool_call_accumulator_partial(acc))}}}'

    steps = [step(lib.beacon_tool_call_accumulator_push(acc, e.encode("utf-8"))) for e in events]
    steps.append(step(lib.beacon_tool_call_accumulator_finish(acc)))
    lib.beacon_tool_call_accumulator_free(acc)
    return "[" + ", ".join(steps) + "]"


def _find_ffi_lib() -> Path | None:
    name = {"Windows": "beacon_ffi.dll", "Darwin": "libbeacon_ffi.dylib"}.get(platform.system(), "libbeacon_ffi.so")
    for profile in ("release", "debug"):
        path = _ROOT / "target" / profile / name
        if path.exists():
            return path
    return None


def _ffi_results(cases: list[dict]) -> dict[str, str] | None:
    lib_path = _find_ffi_lib()
    if lib_path is None:
        return None
    lib = ctypes.CDLL(str(lib_path))
    lib.beacon_string_free.argtypes = [ctypes.c_void_p]
    lib.beacon_string_free.restype = None
    results: dict[str, str] = {}
    for case in cases:
        if case["fn"].startswith("stream") or case["fn"] == "toolCallAccumulate":
            try:
                results[case["id"]] = _ffi_stream(lib, case["fn"], case["args"])
            except RuntimeError:
                results[case["id"]] = "<error>"
            continue
        fn_name, converters = _FFI_SIG[case["fn"]]
        fn = getattr(lib, fn_name)
        fn.restype = ctypes.c_void_p
        c_args = [conv(arg) for conv, arg in zip(converters, case["args"], strict=True)]
        ptr = fn(*c_args)
        if not ptr:
            # Same rendering as the Python and JS runners: <error:CODE>.
            lib.beacon_last_error_code.restype = ctypes.c_char_p
            code = lib.beacon_last_error_code()
            results[case["id"]] = f"<error:{code.decode('utf-8') if code else ''}>"
            continue
        results[case["id"]] = ctypes.cast(ptr, ctypes.c_char_p).value.decode("utf-8")
        lib.beacon_string_free(ptr)
    return results


def _js_results(cases: list[dict]) -> dict[str, str] | None:
    if shutil.which("node") is None or not (cc.WASM_PATH.exists() and cc.SLIM_WASM_PATH.exists()):
        return None
    calls = [{"id": c["id"], "fn": c["fn"], "args": c["args"]} for c in cases]
    proc = subprocess.run(
        ["node", str(_RUNNER)], input=json.dumps(calls), capture_output=True, text=True, encoding="utf-8"
    )
    if proc.returncode != 0:
        raise SystemExit(f"JS runner failed:\n{proc.stderr}")
    raw = json.loads(proc.stdout)
    return {cid: v.get("ok", f"<error:{v.get('err')}>") for cid, v in raw.items()}


def _node_version() -> str | None:
    if shutil.which("node") is None:
        return None
    return subprocess.run(["node", "--version"], capture_output=True, text=True).stdout.strip()


def build_report() -> dict:
    corpus = cc.load_corpus()
    cases = corpus["cases"]
    golden = {c["id"]: c["expected"] for c in cases}
    blocks = sorted({c["fn"] for c in cases})

    bindings = []

    py = _python_results(cases)
    py_match = sum(1 for cid in golden if py.get(cid) == golden[cid])
    bindings.append(
        {
            "language": "python",
            "package": "llm-beacon",
            "version": beacon.__version__,
            "matched": py_match,
            "total": len(golden),
            "byte_identical": py_match == len(golden),
        }
    )

    js = _js_results(cases)
    if js is not None:
        js_match = sum(1 for cid in golden if js.get(cid) == golden[cid])
        bindings.append(
            {
                "language": "javascript",
                "package": "llm-beacon (wasm)",
                "version": beacon.__version__,
                "runtime": _node_version(),
                "matched": js_match,
                "total": len(golden),
                "byte_identical": js_match == len(golden),
            }
        )

    ffi = _ffi_results(cases)
    if ffi is not None:
        ffi_match = sum(1 for cid in golden if ffi.get(cid) == golden[cid])
        bindings.append(
            {
                "language": "c-abi",
                "package": "beacon-ffi",
                "version": _native.VERSION,
                "matched": ffi_match,
                "total": len(golden),
                "byte_identical": ffi_match == len(golden),
            }
        )

    return {
        "report": "beacon cross-language determinism",
        "generated_at_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "core_version": _native.VERSION,
        "unicode_version": _native.unicode_version(),
        "corpus_format": corpus["format"],
        "cases": len(cases),
        "blocks_covered": blocks,
        "platform": platform.platform(),
        "python": f"{platform.python_version()} ({platform.python_implementation()})",
        "bindings": bindings,
        "all_byte_identical": all(b["byte_identical"] for b in bindings),
    }


def _check(report: dict, required: list[str]) -> int:
    """CI gate: every required binding ran and all are byte-identical. Writes nothing."""
    by_lang = {b["language"]: b for b in report["bindings"]}
    failures = [f"{lang}: not available (build it first)" for lang in required if lang not in by_lang]
    failures += [
        f"{b['language']}: {b['matched']}/{b['total']} byte-identical"
        for b in report["bindings"]
        if not b["byte_identical"]
    ]
    langs = ", ".join(f"{b['language']} {b['matched']}/{b['total']}" for b in report["bindings"])
    print(f"conformance check: {report['cases']} cases: {langs}")
    if failures:
        print("FAILED:\n  " + "\n  ".join(failures), file=sys.stderr)
        return 1
    print("all required bindings byte-identical")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--check",
        action="store_true",
        help="verify only (write nothing); exit 1 unless every --require'd binding ran and all are byte-identical",
    )
    parser.add_argument(
        "--require",
        default="python,javascript,c-abi",
        help="comma-separated bindings that must be present with --check (default: %(default)s)",
    )
    args = parser.parse_args(argv)
    report = build_report()
    if args.check:
        return _check(report, [lang for lang in args.require.split(",") if lang])
    _REPORT_PATH.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    langs = ", ".join(f"{b['language']} {b['matched']}/{b['total']}" for b in report["bindings"])
    print(f"determinism report: {report['cases']} cases, {len(report['blocks_covered'])} ops — {langs}")
    print(f"all byte-identical: {report['all_byte_identical']} | core {report['core_version']}")
    print(f"wrote {_REPORT_PATH}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
