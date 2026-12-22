# llm-beacon

[![PyPI version](https://img.shields.io/pypi/v/llm-beacon.svg)](https://pypi.org/project/llm-beacon/)
[![npm version](https://img.shields.io/npm/v/llm-beacon.svg)](https://www.npmjs.com/package/llm-beacon)
[![crates.io](https://img.shields.io/crates/v/beacon-core.svg)](https://crates.io/crates/beacon-core)
[![Python versions](https://img.shields.io/pypi/pyversions/llm-beacon.svg)](https://pypi.org/project/llm-beacon/)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)

> Turn messy LLM output into validated, testable data.

Models wrap JSON in prose and markdown fences, emit tool calls in half a dozen
formats, get cut off mid-object, and paste API keys into your logs. The usual
fixes (a greedy regex, a "repair" library that guesses, `json.loads` in a
`try`) work in the demo and break in production, and none of it can be tested
because the model never answers the same way twice.

llm-beacon is the layer between your code and the model:

- **Parse** JSON out of prose, fences and citations, strictly. A malformed
  answer raises an error with the exact position instead of a silent guess.
- **Parse tool calls** in the Hermes, Mistral, Llama, XML, OpenAI, Anthropic
  and Python-call formats, all normalized to one shape.
- **Validate** against JSON Schema (or a Pydantic model) and get every
  violation back in a fixed order, with stable messages you can feed back to
  the model.
- **Stream**: parse JSON and tool calls, and redact secrets, while the
  response is still arriving, in linear time.
- **Redact** emails, phone numbers, card numbers, keys and tokens before text
  reaches a log or a model.
- **Test** the code around the model with snapshot tests over recorded
  responses, and prove what a pipeline did with a tamper-evident ledger.

Every block is a pure function: same input, same output, on every machine, in
every language. The core is Rust, and the Python, JavaScript and C bindings
produce byte-identical output, checked by a shared conformance corpus.

There is no telemetry and no network access in any block, and the core logs
nothing. The only logger in the package is the opt-in LangChain
`BeaconCallbackHandler`.

**[Documentation](https://www.anshumanbuilds.dev/beacon/)** · **[Playground](https://www.anshumanbuilds.dev/beacon/playground/)** · **[Changelog](CHANGELOG.md)**

## Install

| Language | Package | Install |
| --- | --- | --- |
| Python 3.10–3.14 | [`llm-beacon`](https://pypi.org/project/llm-beacon/) (import `beacon`) | `pip install llm-beacon` |
| JavaScript / TypeScript (Node, browser) | [`llm-beacon`](https://www.npmjs.com/package/llm-beacon) (WebAssembly) | `npm install llm-beacon` |
| Rust | [`beacon-core`](https://crates.io/crates/beacon-core) | `cargo add beacon-core` |
| C (or any language with a C FFI; no Go or JVM package yet) | [`beacon-ffi`](crates/beacon-ffi) (C ABI, build from source) | `cargo build -p beacon-ffi --release` |

Python wheels are abi3 (one wheel per platform covers every supported Python)
`llm-beacon` depends only on `beacon-stream` at the same version, which pip and npm install automatically. `beacon-stream` has no runtime dependencies.

## Quickstart

This runs as pasted. Replace `llm` with your own client.

```python
from beacon import template, extract_json, MalformedOutputError, SchemaValidationError

INTENT = {
    "type": "object",
    "properties": {
        "intent": {"type": "string", "enum": ["cancel", "refund", "question"]},
        "confidence": {"type": "number", "minimum": 0, "maximum": 1},
    },
    "required": ["intent", "confidence"],
}

def llm(prompt: str) -> str:
    # Stand-in for your model call (OpenAI, Anthropic, a local model, ...).
    return 'Sure! ```json\n{"intent": "cancel", "confidence": 0.93}\n``` Hope that helps.'

# 1. Render the prompt. User input is XML-escaped, so it can't close the tag.
prompt = template(
    "Classify the message as JSON.\n<message>{message}</message>",
    message="I want to cancel my subscription",
)

# 2. Extract and validate in one call. Fences and prose are handled;
#    malformed JSON and schema violations raise.
result = extract_json(llm(prompt), schema=INTENT)
print(result)  # {'intent': 'cancel', 'confidence': 0.93}

# 3. Errors are precise and stable, so they make good retry feedback.
try:
    extract_json('{"intent": "explode", "confidence": 1.5}', schema=INTENT)
except (MalformedOutputError, SchemaValidationError) as err:
    print(err.code)  # schema.validation_failed
    print(err)
    # 2 schema violations:
    #   - /intent: "explode" is not one of ["cancel", "refund", "question"]
    #   - /confidence: 1.5 is greater than the maximum of 1
```

## The blocks

| Block | What it does |
| --- | --- |
| `template(source, **vars)` | `{name}` substitution in one pass. Missing or unused variables raise, values are XML-escaped by default (`{name!raw}` opts out) |
| `extract_json(text)` | Finds the JSON in fenced or prose-wrapped output; strict RFC 8259; `select=`/`kind=` when there are several values; errors carry a position |
| `parse_partial(text)` / `stream_json(chunks)` | The value so far of truncated or still-streaming JSON, and each array item or object member as soon as it is complete |
| `parse_tool_call(text)` / `stream_tool_calls(chunks)` | Hermes `<tool_call>`, Mistral `[TOOL_CALLS]`, Llama `<\|python_tag\|>`, `[TOOL_CALL]`, XML `<invoke>`, OpenAI/Anthropic JSON, `name(k=v)`, gpt-oss harmony, DeepSeek, Kimi K2, GLM |
| `validate_schema(value, schema)` | JSON Schema (including `$ref`, `anyOf` and Pydantic output). All violations, in a fixed order, with stable messages; never coerces |
| `redact(text)` / `stream_redact(chunks)` / `detect_pii(text)` | Emails, phones, SSNs, Luhn-checked cards, API keys, JWTs, private keys, IPs, plus your own patterns and terms ([scope](#what-redaction-does-not-cover)) |
| `detect_injection(text)` / `scan_arguments(args)` | Flags text that looks like a prompt-injection attempt, in retrieved documents or tool arguments. A heuristic signal, not a gate |
| `normalize(text)` | NFKC, whitespace collapsing, zero-width and control-character removal, optional accent stripping and lowercasing |
| `hash_content(value)` | BLAKE3 over a type-tagged canonical encoding; dict key order never matters |
| `retry.classify(exc)` | Retry or fail, with a reason and a backoff delay. Jitter is deterministic, so the same failure gives the same delay |
| `Pipeline.run_recorded` / `verify` | A tamper-evident ledger of what each step did, verified offline with no model and no network |

Full reference: [docs/blocks_reference.md](docs/blocks_reference.md).

### What redaction does not cover

The detectors match things with a recognisable shape. **Person names, postal
addresses, dates of birth and other free-form PII are not detected.** Pass the
identifiers you know about as `terms` or `patterns`, and use an NER-based tool
such as [Microsoft Presidio](https://microsoft.github.io/presidio/) for names
and addresses in free text.

## Streaming

```python
from beacon import stream_json

chunks = ['[{"id": 1}, {"id"', ': 2}, {"id": 3}]']   # e.g. tokens from your client
for item in stream_json(chunks):
    print(item)   # {'id': 1}, then {'id': 2}, then {'id': 3}, each as soon as it is complete
```

Each item is emitted once, whatever the chunk boundaries. The same engines are
in JavaScript (`StreamParser`, `streamJson`), C (`beacon_json_stream_*`) and
Rust. See [streaming](https://www.anshumanbuilds.dev/beacon/blocks/streaming/).

## Snapshot testing

Most LLM apps have no tests because the model's output isn't deterministic.
Everything around the model is, though. Record a model response once, then
snapshot what your code does with it:

```python
# tests/test_intents.py
from pathlib import Path
from beacon import extract_json
from beacon.snapshots import assert_snapshot

FIXTURES = Path(__file__).parent / "fixtures"      # recorded model responses
INTENT = {"type": "object", "required": ["intent"]}

def test_cancel_intent():
    raw = (FIXTURES / "cancel.txt").read_text()
    assert_snapshot("intents/cancel", extract_json(raw), input=raw, schema=INTENT)
```

The first run writes `snapshots/intents/cancel.yaml`. Every later run compares
against it byte for byte and shows a diff if anything changed. In CI (where
`CI` is set) a missing snapshot fails. When a change is intended:

```bash
python -m beacon.snapshots update
```

There's also a pytest `snapshot` fixture and `assert_golden` for whole
datasets. See [docs/snapshot_testing.md](docs/snapshot_testing.md).

## Integrations

18 optional integrations, each lazily imported (`import beacon` never imports a
framework) and most duck-typed, so they work without the framework's extra.
Eight are Tier 1 and CI runs them against the real framework (OpenAI,
Anthropic, Gemini, LiteLLM, LangChain, Pydantic AI, LlamaIndex, DSPy), plus a
weekly job against the latest releases. The other ten are tested only against
fake objects shaped like the framework's, so treat them as experimental.

| | Integrations |
| --- | --- |
| Model SDKs | OpenAI, Anthropic, Google Gemini, LiteLLM |
| Frameworks | LangChain, LlamaIndex, Pydantic AI, DSPy, Haystack |
| Agents | OpenAI Agents SDK, CrewAI, AutoGen, Agno, smolagents, Strands Agents, Semantic Kernel |
| Protocols and tracing | MCP, OpenTelemetry |

```bash
pip install "llm-beacon[langchain]"     # or [anthropic], [mcp], [otel], ...
```

See [docs/integrations.md](docs/integrations.md) for the modules and APIs.

## Stability promise

The output of every block, including error codes and messages, is part of the
API ([the contract](docs/determinism_guarantees.md)):

- **Patch releases** never change any output for any input.
- **Minor releases** only add, with one narrow exception: a change to the
  output for some input is listed under "Behaviour changes" in the
  [changelog](CHANGELOG.md), with the class of input it affects. A call that
  worked returns the same value unless it is on that list, and snapshots
  written under the previous minor version keep passing unless they are.
- **Major versions** mark new surface, not breakage. No release up to and
  including 2.0 changed the output, error code or message of an existing
  block. 2.1.0 is the first to list behaviour changes, all for schemas with
  `x-*` keys, OpenAPI's `nullable` or a `$ref` into an `x-*` subtree.
  2.2.0 lists its own: new tool-call formats that now parse instead of
  raising, `repair_json` reporting repairs it used to make silently, and a new
  `in_progress` field on `parse_partial` results
  (see the [changelog](CHANGELOG.md)).

## Development

```bash
git clone https://github.com/IND-Anshuman/beacon.git && cd beacon
python -m venv .venv && . .venv/bin/activate   # Windows: .venv\Scripts\activate
pip install maturin pytest pyyaml hypothesis
maturin develop
pytest                                   # Python tests + snapshot tests
cargo test --workspace --no-default-features   # Rust core and C ABI (no Python needed)
cargo clippy --all-targets -- -D warnings
python tests/conformance/report.py       # cross-language conformance report
python benches/determinism_overhead.py   # per-call overhead
```

## Security

Report vulnerabilities privately through GitHub's **Report a vulnerability**
button, not a public issue. [SECURITY.md](SECURITY.md) covers what's in scope
and how to verify the provenance of published packages.

## License

MIT
