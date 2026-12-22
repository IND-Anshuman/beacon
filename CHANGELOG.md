# Changelog

All notable changes to beacon are documented here. beacon follows semantic
versioning, with the extra compatibility rules in
[docs/determinism_guarantees.md](docs/determinism_guarantees.md): patch
releases never change block output, including error messages.

Each release lists **Behaviour changes** separately. Those are any
input whose output differs from the previous release.

## [2.2.0] - 2026-12-22

### Behaviour changes

- `parse_partial` output has one more field, `in_progress` (see Added). The
existing fields are unchanged. Code that compares the whole C ABI or JS result
object, rather than reading fields, sees a difference.
- Tool-call inputs in the four formats above (`harmony`, `deepseek`, `kimi`,
`glm`) that previously raised an error (or `no tool call found`) now parse.
Any input that parsed before parses identically. A malformed input in one of
these formats still raises `MalformedOutputError`, now with the error code
of the new parser. Input class: gpt-oss, DeepSeek, Kimi K2 and GLM tool-call
text.
- `repair_json` now lists changes it used to make silently, so every change
appears in `repairs` (safe-repair contract). New repair kinds:
`invalid_escape` (unknown `\q` escapes kept as `q`, bad or unpaired `\u`
escapes replaced by U+FFFD), `missing_comma`, `missing_colon`, and
`number_format` (`1.` read as `1.0`). The value is unchanged; only the
`repairs` list gains entries. Input class: near-JSON with those defects.
- Qwen3-Coder XML tool calls (`<function=NAME>` inside `<tool_call>`) that
raised `MalformedOutputError` now parse as `qwen_xml`. Any input that parsed
before parses identically. Input class: Qwen3-Coder tool-call text.

### Added

- Streaming cookbook: a recipe page and `examples/09_streaming_cookbook.py`,
showing OpenAI, Anthropic and Gemini streaming tool calls going through
`ToolCallAccumulator` into a UI. It runs offline from recorded fixtures and is
part of the test suite.
- `benches/repair_differential.py`: a seeded differential check of the
`repair_json` contract against `json_repair`, with results in the docs.
- `parse_partial` results gain `in_progress` (JS `inProgress`; C ABI and
canonical JSON `in_progress`): the JSON Pointers of the values that may still
change, so a UI can render finished fields while the rest streams in. The
partial-JSON promises (never report an unfinished value as final, never return
`{}` for non-JSON, linear time) are documented and tested.
- `parse_tool_call` / `parse_tool_calls` / `stream_tool_calls` read four more
model chat-template formats, tried only after every existing format has
found nothing or failed: `harmony` (gpt-oss
`<|channel|>commentary to=functions.NAME<|constrain|>json<|message|>{...}<|call|>`),
`deepseek` (DeepSeek V3 `function<｜tool▁sep｜>NAME` plus a fenced JSON block,
and V3.1/V3.2 `NAME<｜tool▁sep｜>{...}`), `kimi` (Kimi K2
`functions.NAME:IDX<|tool_call_argument_begin|>{...}`) and `glm` (GLM 4.5/4.7
`<tool_call>NAME<arg_key>K</arg_key><arg_value>V</arg_value></tool_call>`).
The new ids appear in `include_format=True` output. MiniMax M2, Granite and
Llama 4 pythonic output already parsed (as `xml_invoke`, `json` and
`python`) and is unchanged.
- `parse_tool_call` / `parse_tool_calls` / `stream_tool_calls` read Qwen3-Coder
XML tool calls (`<tool_call>\n<function=NAME>\n<parameter=K>\nV\n</parameter>\n</function>\n</tool_call>`,
one or more per message) as format `qwen_xml`, in the same
after-everything-else tier as `harmony`, `deepseek`, `kimi` and `glm`. A
value that parses as JSON is JSON, anything else is a string, and whitespace
around a value is trimmed. Qwen3-Coder text used to raise
`MalformedOutputError` in the `hermes` tier; it now parses, and a malformed
call raises with a `qwen_xml` error code.
- `ToolCallAccumulator` assembles tool calls from a model provider’s
streaming events: OpenAI Chat Completions chunks (`provider="openai"`),
OpenAI Responses API events (`"openai_responses"`), Anthropic Messages
events (`"anthropic"`) and Gemini chunks (`"gemini"`). `push(event)` returns
the calls that event completed as `{id, name, arguments, index}` with the
arguments parsed, `finish()` completes the rest, and `partial()` lists every
call so far with in-progress arguments read by `parse_partial`. Fragments are
appended and parsed once per call, so the work is linear in the bytes
received, and any split of the same arguments gives the same calls. Argument
text that is not a JSON object raises `tool_call.invalid_arguments`; new
codes `tool_call.invalid_event` and `tool_call.invalid_provider`. Available
in Python (`beacon` and `beacon_stream`, events as dicts), JavaScript
(`llm-beacon` and `beacon-stream`, events as plain objects) and the C ABI
(`beacon_tool_call_accumulator_*`, events as JSON text). The conformance
corpus gains one case per provider (`toolCallAccumulate`).
- `beacon_stream.compat.partial_json` and `beacon_stream.compat.json_repair` (Python), and `beacon-stream/compat` (`jsonrepair`, `parse` and `Allow`; JavaScript): drop-in look-alikes of `partial-json-parser`, `json_repair`, `jsonrepair` and `partial-json`, so migrating is a one-line import change. Built on `parse_partial` and `repair_json`; no existing output changes. See the migration guide for each intentional difference.

### Fixed

- `repair_json` ran in quadratic time (about 17 s for a 1 MB input with many
repairs) because it recounted code points from the start of the text for
every repair, and objects with many keys compared each key against all
earlier keys. Both are now linear. Output, including `at` offsets, is
unchanged.
- `ToolCallStream` (`stream_tool_calls`) ran in quadratic time on dense input
because it re-parsed its whole buffer on every chunk containing `)`, `}`,
`]` or `>`. For `hermes`, `bracket` (JSON form) and `xml_invoke` it now
scans each byte once and hands only a call’s own span to the parser, so the
work is linear in the input. Calls come out at the same chunk as before and,
for any chunking, equal `parse_tool_calls` of the whole text. Raw `json`,
`python`, `llama`, `mistral`, `bracket` in `name=...;args=...` form,
`harmony`, `deepseek`, `kimi`, `glm`, `qwen_xml`, and any text that mixes
formats, still re-parse the buffer on closing chunks and stay quadratic. A
`glm` call is now emitted when its `</tool_call>` arrives (a prefix of it
could be emitted before).

## [2.1.0] - not released separately (first shipped in 2.2.0)

The slim `beacon-stream` engine packages, compiled schemas, an opt-in JSON Schema 2020-12 dialect, and the Python speed work. A call that worked in 2.0.0 returns the same value, except for the inputs listed under Behaviour changes.

### Behaviour changes

- `x-*` keys no longer raise `SchemaError`; input class: schemas containing
`x-` keys. They are annotations in every dialect.
- A schema containing OpenAPI’s `nullable` still raises `SchemaError`, but
the error code is now `schema.nullable` (was `schema.invalid`) and the
message gives the JSON Schema form, for example
`{"type": ["string", "null"]}`; input class: schemas containing a
`nullable` key.
- Part of the `x-*` change: a `$ref` into a subtree under an `x-*` key (and,
under 2020-12, into any position the schema check skips, such as the
unknown keyword `components` in OpenAPI) is now checked and compiled like
the rest of the schema: unknown keywords in it raise `SchemaError` (default
dialect), bad regexes raise `SchemaError`, and its `pattern` is matched
instead of silently failing. Under the default dialect only refs whose
path passes through an `x-*` key are affected; every other schema keeps its
2.0 result. Input class: schemas with a `$ref` into an `x-*` subtree.

### Changed (no output change)

- Optional submodules load lazily on first use; long-running native calls release the GIL (stream `feed` keeps the GIL so concurrent use of one stream is serialised as before).

### Known issues

- Denormal `multipleOf`: `5e-324` is reported valid for `{"multipleOf": 2}` in both dialects, while `1e-300` is rejected. Parked for the maintainer; 2.0.0 output is unchanged.
- Quadratic time in `repair_json` on large inputs (about 17 s for a 1 MB input with many repairs) and in `ToolCallStream`, which re-parses its buffer on each chunk with a closing bracket. Output is correct. If you feed untrusted streams, cap the input size. A fix is planned for 2.2.
- Under `dialect="2020-12"`, whether `schema.pattern_limit` fires depends on the pattern and on the length of the string being checked, so a pattern that works on short strings can raise on long ones. The default dialect has no step limit.

### Added

- **`beacon-stream`** on PyPI and npm: the engine (`extract_json`, `repair_json`, `parse_partial`, `parse_tool_call`, `JsonStream` / `StreamParser` and `StreamToolCalls`) without the blocks, as a small wheel (≤ 400 KB) and npm package (≤ 150 KB gzipped, size-gated in CI). It uses the workspace version. `llm-beacon` now depends on it, pinned exactly (`beacon-stream==2.1.0`), and re-exports the engine: `except beacon.MalformedOutputError` still catches errors from `beacon.extract_json`, and `llm-beacon` fails loudly at import if the two versions differ. On crates.io the slim build is `beacon-core` with `default-features = false, features = ["engine"]`; no new crate is published.
- **`Schema`** (Python and JavaScript): compile a schema once, validate many instances. About 2.5 µs per call against about 130 µs for the one-shot `validate_schema` on the benchmark schema.
- **JSON-Schema-Test-Suite in CI:** the draft 2020-12 suite runs against `dialect="2020-12"`: 1,145 of 1,265 tests pass (90.5%). The 120 skips are listed with reasons in `tests/json_schema_suite_skip.txt`: 44 `$dynamicRef` (not implemented) and 76 `remote refs` (a `$ref` to a URI other than `#...`, such as another document or an `$id`-resolved URI, is not supported). Plus a `jsonschema` oracle.
- **Benchmarks and fuzzing:** criterion benches with a 25 % regression gate (`bench.yml`) and cargo-fuzz targets (`fuzz.yml`), both CI-only.
- **Integration tiers:** the adapters for Anthropic, Gemini and LiteLLM are tested against the real SDK types, and a weekly workflow (`integrations-weekly.yml`) installs each extra against its latest release and opens an issue on breakage.
- **Supply chain:** `cargo deny` (licences, yanked crates, advisories) in CI, a CycloneDX SBOM for the Rust crates (beacon-core, beacon-ffi and the Python bindings) attached to each GitHub release, and `GOVERNANCE.md`.
- `dialect="2020-12"` for `validate_schema`, `schema_errors` and `Schema`
(Python), `{dialect: '2020-12'}` (JS) and `beacon_schema_errors_dialect`
(C ABI): unknown keywords are annotations, `pattern` is ECMA-262, `$ref`
resolves `$anchor`, and `unevaluatedItems` is supported. The default
`dialect="beacon"` keeps the 2.0 behaviour. Any other name raises a plain
`ValueError` in Python (no `.code`); JS and the C ABI report the code
`schema.invalid_dialect`.
- `assert_formats=True` / `{assertFormats: true}`: checks `date`, `time`,
`date-time`, `email`, `ipv4`, `ipv6`, `uuid`, `uri` and `json-pointer`.
Off by default (`format` stays an annotation).
- New error code `schema.pattern_limit`: a `dialect="2020-12"` pattern over
1,000 characters or 10,000,000 regex engine steps on one string (one step is
one executed instruction, start position tried, or character scanned or
compared; lookarounds included). Counted, never timed. The budget is per
string and per pattern, and backtracking memory is bounded by it. Under
2020-12 an `$anchor` inside a skipped subtree (`x-*`, unknown keywords)
cannot be a `$ref` target.
- Vendored ECMA-262 engine: an unsafe-free, trimmed copy of `regress` 0.12.0
(MIT OR Apache-2.0) with a deterministic step limit, in
`crates/beacon-core/src/ecma_regex/`, behind the new `beacon-core` feature
`ecma-regex` (in `full`). See `THIRD_PARTY_NOTICES`.
- Core API: `validate_schema::{Dialect, Options, validate_with}` and
`CompiledSchema::with_options`.

### Version history

- PyPI `llm-beacon` 0.3.0 shipped the 1.0 code (the 1.0.0 entry below); the next PyPI release was 2.0.0.
- npm `llm-beacon` `0.0.0-stage` was a pre-release placeholder, not a release. Use 2.0.0 or later.

## [2.0.0] - 2026-12-10

v2.0: verifiable runs, streaming, more bindings and cross-language
conformance (Pillars A, B, C and D), the linear native streaming engine, and
the developer-experience pass. No existing block output, error code or message
changed. This is also the first release to ship the 1.1.0 work below on the
registries.

### Added

- **Provenance ledger** — `Pipeline.run_recorded` / `arun_recorded` emit a
  tamper-evident `Ledger` (a `hash_content` chain of per-block records), and
  `beacon.verify` (plus `beacon.aio.verify`) checks it offline: chain integrity
  always, and full output reproduction when given the pipeline and inputs. No
  model, no network. New public types: `Ledger`, `LedgerRecord`,
  `RecordedResult`, `VerifyReport`. Non-deterministic data (timestamps, host)
  lives in `Ledger.meta`, outside the hashed content. Records what the
  deterministic boundary did — not an evaluation of the model.
- **Streaming engine** — `StreamParser` (and the `stream_json` /
  `beacon.aio.stream_json` generators) run `parse_partial` incrementally over
  a growing stream, emitting committed top-level items (array elements, object
  members, or a final scalar) the moment each settles. The headline property is
  **chunk-boundary invariance** — the same bytes, split any way, yield the same
  items and final value — fuzz-tested over arbitrary JSON. New public types:
  `StreamParser`, `StreamUpdate`. Implemented in `beacon-core` (`beacon_core::stream`)
  as a byte-level scanner, so a stream costs **linear** time: a 174 KB array fed
  8 bytes at a time takes 40 ms (a re-parse-per-chunk design took 63 s).
  Every update is differentially tested against re-parsing the whole buffer.
  `StreamUpdate.value` is computed when first read.
- **Streaming redaction** — `StreamRedactor` / `stream_redact` /
  `beacon.aio.stream_redact` redact a text stream so that a secret is never
  emitted across a chunk boundary; the concatenated output equals `redact` of
  the whole text, for any split, whenever no match is longer than
  `max_secret_len` (default 1024) — fuzz-tested against batch `redact`. Each
  detector resumes its scan where it left off (no re-scanning), text is released
  in steps of about `max_secret_len` characters, and options are validated when
  the redactor is created. 100 KB in 16-character chunks: 5 ms.
- **Streaming tool-call detection** — `StreamToolCalls` / `stream_tool_calls` /
  `beacon.aio.stream_tool_calls` emit each tool call (any recognized format) the
  moment it finishes parsing; the yielded calls equal `parse_tool_calls` of the
  whole text, in order, for any chunking (fuzz-tested). The buffer is re-read
  only when a chunk contains a character that can close a call (`)`, `}`, `]`,
  `>`) and at close.
- **Streaming in JavaScript and the C ABI**:
  - npm `llm-beacon` gains `StreamParser`, `StreamRedactor` and
    `StreamToolCalls`, plus async `streamJson`, `streamRedact` and
    `streamToolCalls`. They accept any iterable or async iterable (such as a
    `ReadableStream`) of strings or UTF-8 bytes. Bytes may split a character
    anywhere.
  - `beacon-ffi` gains opaque handles: `beacon_json_stream_*`,
    `beacon_redact_stream_*` and `beacon_tool_call_stream_*`. A chunk may end
    mid-character. Declarations are in `beacon.h`.
  - The conformance corpus adds nine streaming transcripts (70 cases). All
    three bindings are byte-identical.
- **Fixed:** a JSON stream no longer emits the last item twice when trailing
  garbage follows a complete value (`[1, 2]` then ` x`). Objects with
  duplicate keys are documented as the one exception to chunk-boundary
  invariance.
- **Cross-language conformance** — a single language-neutral golden corpus
  (`tests/conformance/corpus.json`, 70 cases across 15 blocks and the three streaming engines) that the Python
  wheels *and* the JavaScript/wasm package are both asserted byte-identical
  against, plus a reproducible determinism report
  (`tests/conformance/report.py`) and a docs page. Regenerate the golden
  deliberately with `python tests/conformance/generate.py`.
- **`beacon-ffi` crate** — a stable C ABI over `beacon-core` (all 15
  cross-language blocks), the FFI foundation for native bindings (Go, JVM, C).
  Returns beacon's canonical JSON text, byte-identical to the other bindings
  (proven: it runs the shared golden corpus and is a third binding in the
  determinism report — python/javascript/c-abi all 61/61). Thread-local error
  codes, a `beacon.h` header, Rust-tested marshalling; builds to a
  `cdylib`/`staticlib`.
- **Error diagnostics** — `BeaconError.explain()` (deterministic cause/fix/
  context), `.details()` (structured dict), and `beacon.explain_code(code)`.
- **CLI** — `beacon doctor` (versions + pinned data versions), `beacon explain
  <code>`, and a global `beacon --explain <command> …`.

### Behaviour changes

None. Additive only.

### Pinned data versions

- Unicode tables: 18.0.0 (`beacon.UNICODE_VERSION`).
- Canonical hash encoding: v1.
- Snapshot file format: v1.
- Ledger format: v1.

## [1.1.0] - not released separately (first shipped in 2.0.0)

The Adoption & Launch phase: more framework adapters, problem-shaped docs and a
published benchmark. Purely additive — no existing block output, error code or
message changed.

### Added

- **Eight framework integrations** — thin, duck-typed adapters (no hard
  dependency on the framework) following the existing convention: OpenAI Agents
  SDK, smolagents, Haystack, Strands Agents, AutoGen, CrewAI, Agno and Semantic
  Kernel. Each normalizes tool calls to `{"name", "arguments"}` and/or validates
  output, with provider-prefixed error codes, plus a `pip install
  "llm-beacon[...]"` extra for each.
- **Vercel AI SDK adapter** (`llm-beacon/vercel`) — a duck-typed TypeScript
  adapter on the npm package: `validatedToolCalls`, `parseOutput` and
  `toolSchemas`, with the same behaviour and error codes as the Python adapters.
- **Recipes** — a symptom-organized documentation section (prose instead of
  JSON, truncated output, unknown tool, PII, retry storms, injection in a tool
  arg, and more), each page stating what the block does *not* do.
- **Overhead benchmark** — a docs page with the measured per-call cost of every
  block (microseconds), reproducible via `benches/determinism_overhead.py`.

### Behaviour changes

None. This release only adds adapters and documentation.

### Pinned data versions

- Unicode tables: 18.0.0 (`beacon.UNICODE_VERSION`).
- Canonical hash encoding: v1.
- Snapshot file format: v1.

## [1.0.0] - 2026-11-06

Published to npm and crates.io. On PyPI this code shipped as `0.3.0`; the
next PyPI release was 2.0.0.

v1.0 takes the core cross-language. The pure-Rust blocks are now a standalone,
publishable crate, and the same code ships to JavaScript/TypeScript via
WebAssembly — proven byte-identical to the Python package by a shared corpus.
No existing block output, error code or message changed.

### Added

- **`beacon-core` crate** — the pure-Rust blocks, dry-run-publishable to
  crates.io (no PyO3). The repo is now a Cargo workspace: `beacon-core`
  (core), `beacon-python` (the PyO3 `llm-beacon` wheels), `beacon-wasm` (the
  docs playground) and `beacon-js` (the npm package).
- **`parse_partial`** — parse an incomplete JSON prefix, as it streams, into
  the best value so far, reporting `complete` and `consumed`. Strict JSON
  tolerant only of truncation; no repair log. In `beacon`, `beacon.aio`, the
  CLI (`beacon partial`) and JavaScript.
- **`extract_citations`** — numeric markers (`[1]`, `[1, 2]`, `[1-3]`),
  Markdown footnotes (`[^id]`) and inline URLs, as ordered spans.
- **`detect_injection`** / **`scan_arguments`** — deterministic flag-only
  heuristics (SQL injection, shell metacharacters, path traversal, common
  prompt-injection phrases) over text and over tool-call arguments. Explicitly
  **not** a security guarantee.
- **`llm-beacon` npm package** — the full core compiled to WebAssembly with
  wasm-bindgen, with idiomatic TypeScript types; runs in Node (ESM) and the
  browser.
- A cross-language golden corpus asserting byte-identical output between the
  Python and JavaScript builds.

### Pinned data versions

- Unicode tables: 18.0.0 (`beacon.UNICODE_VERSION`).
- Canonical hash encoding: v1.
- Snapshot file format: v1.

## [0.1.0] - 2026-10-26

First release, published on PyPI as `llm-beacon` (import name `beacon`).

### Added

- Blocks, implemented in Rust via PyO3 0.30: `template`, `template_variables`,
  `extract_json`, `extract_json_detailed`, `parse_tool_call`,
  `parse_tool_calls`, `validate_schema`, `schema_errors`, `normalize`,
  `hash_content`, `redact`, `detect_pii`, `retry.classify`,
  `retry.backoff_delay`, `retry.call`.
- `Pipeline` / `Block` composition with hash traces.
- Snapshot testing: `assert_snapshot`, pytest `snapshot` fixture,
  `--beacon-snapshot` option, `python -m beacon.snapshots update|check`.
- Integrations: OpenAI SDK, LangChain, LlamaIndex, Pydantic AI, DSPy.
- abi3 wheels for CPython 3.10+.

### Pinned data versions

- Unicode tables: 18.0.0 (`beacon.UNICODE_VERSION`).
- Canonical hash encoding: v1.
- Snapshot file format: v1.
