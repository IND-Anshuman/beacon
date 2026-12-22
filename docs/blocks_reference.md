# Blocks reference

Every block is a pure function (see
[determinism_guarantees.md](determinism_guarantees.md)). Positions in errors
and results are **code-point offsets** into the Python `str`, plus 1-based
`line`/`column`. Positional error messages end with `(line L, column C)`.

- [template](#template)
- [extract_json](#extract_json)
- [parse_tool_call](#parse_tool_call)
- [validate_schema](#validate_schema)
- [normalize](#normalize)
- [hash_content](#hash_content)
- [redact / detect_pii](#redact--detect_pii)
- [retry](#retry)
- [Pipeline / Block](#pipeline--block)
- [Error codes](#error-codes)

---

## template

```python
template(source, mapping=None, /, *, strict=True, escape="xml", **variables) -> str
template_variables(source) -> list[str]
```

| Syntax | Meaning |
| --- | --- |
| `{name}` | substitute `name` (`[A-Za-z_][A-Za-z0-9_]*`), escaped per `escape` |
| `{name!raw}` | substitute without escaping |
| `{{`, `}}` | literal `{`, `}` |

Anything else in braces is a `TemplateSyntaxError`: format specs
(`{x:.2f}`), attribute/index access (`{x.y}`, `{x[0]}`), positional fields
(`{}`, `{0}`), spaces (`{ x }`), other conversions (`{x!r}`).

* **Single pass.** Values are inserted literally; `{b}` inside a value is never
  expanded.
* **Values** must be `str`, `int`, `float` or `bool` (converted with `str()`).
  Other types raise `TypeError`, so serialize them explicitly.
* **`strict=True`** (default): missing variables → `MissingVariableError`;
  unused variables → `ExtraVariableError`. Missing is checked first. `names`
  is sorted.
* **`strict=False`**: missing placeholders stay as written (`{name}`); extras
  are ignored.
* **`escape`**:
  * `"xml"` (default): `&` → `&amp;`, `<` → `&lt;`, `>` → `&gt;`, so a value
    cannot close `</user_input>` and inject instructions outside the tag.
  * `"json"`: escaped for use inside a JSON string literal (quotes, backslash,
    control characters).
  * `"none"`: unchanged.

Escaping reduces structural prompt injection, but it does not make untrusted
text safe on its own. Keep untrusted input inside clearly delimited sections.

## extract_json

```python
extract_json(text, *, schema=None, select="first", kind="auto", required=True) -> Any
extract_json_detailed(text, *, select="first", kind="auto") -> Extraction
```

**Algorithm**

1. **Fences.** A line starting (≤ 3 spaces) with ```` ``` ```` or `~~~` opens a
   fence, closed by a line with the same character repeated at least as many
   times. An unclosed fence runs to the end of the text (a truncated
   response). *JSON fences* are fences labelled `json` (case-insensitive), or
   unlabelled fences whose content starts with `{` or `[`. If any JSON fence
   exists, **only** JSON fences are candidates, and each must contain exactly
   one JSON document.
2. **Inline scan.** Otherwise the text is scanned left to right; at each `{`
   or `[` a strict JSON value is parsed. Success → candidate, scanning resumes
   after it. A failure at a *JSON-like opener* (`{` followed by `"`, `'` or `}`;
   `[` followed by `{`, `[`, `"` or `]`; whitespace allowed in between) is a
   *malformed candidate*, and scanning resumes after the failure point.
   Values nested inside a failed value are never returned. Other failures
   (`{name}`, `[1-3]`, `[see below]`) are treated as prose.
3. **`kind`.** `"auto"` keeps objects if any exist, else arrays, which skips
   citation markers like `[1]`. `"object"`, `"array"` or `"any"` (text order).
4. **`select`.** `"first"`, `"last"`, `"largest"` (by length; ties → first;
   raises if any candidate is malformed) or `"only"` (more than one candidate
   raises `extract_json.multiple_candidates`). Selecting a malformed candidate
   raises its parse error.

**Parsing is strict RFC 8259:** no trailing commas, comments, single quotes,
unquoted keys, `NaN`/`Infinity`, leading zeros, unescaped control characters,
lone surrogates or duplicate keys. Nesting deeper than 512 levels raises
`json.too_deep`. Integers of any size become exact `int`s; numbers with a
fraction or exponent become `float`s (correctly rounded; overflow raises
`json.number_out_of_range`). Key order is preserved.

`required=False` returns `None` when there is no candidate at all. Malformed
JSON still raises. `schema=` validates the result with `validate_schema`.

`Extraction` fields: `value`, `start`, `end` (code points of the JSON text),
`source` (`"whole"`, `"fence"`, `"inline"`), `candidates` (count after the
kind filter).

## repair_json

```python
repair_json(text, *, schema=None) -> RepairResult
```

The opt-in, tolerant counterpart to `extract_json`. It accepts the near-JSON
models actually emit and returns the value **plus a complete, ordered log of
every change**. Nothing is repaired silently. `extract_json` stays strict; this
is a separate block you reach for deliberately.

It is **document-oriented**: it repairs the JSON value at the start of the text
(after stripping a BOM and leading comments/whitespace) and ignores trailing
content. For JSON embedded in prose, call `extract_json` first. If there is no
JSON value to repair, it raises `NoJSONFoundError` (`json.not_found`).

**Repairs recorded** (each a `Repair(kind, at, detail)`, `at` a code-point
offset):

| kind | what it fixes |
| --- | --- |
| `trailing_comma` | `,` before `}` or `]` |
| `single_quotes` | `'...'` strings |
| `smart_quotes` | `“ ” ‘ ’` used as quotes |
| `unquoted_keys` | bare identifier keys |
| `python_literals` | `True` / `False` / `None` → `true` / `false` / `null` |
| `comment` | `//` line and `/* */` block comments |
| `nan_infinity` | `NaN` / `Infinity` / `-Infinity` → `null` |
| `control_chars` | literal control characters inside strings |
| `bom` | a leading UTF-8 byte-order mark |
| `duplicate_keys` | duplicate object keys (last value wins) |
| `leading_zeros` | `007` → `7` |
| `truncated` | input cut off early: open containers and strings are closed |
| `invalid_escape` | unknown `\q` escapes (kept as `q`) and bad or unpaired `\u` escapes (replaced by U+FFFD) |
| `missing_comma` | a `,` missing between array items or object members |
| `missing_colon` | a `:` missing after an object key |
| `number_format` | `1.` / `1.e5` (no digit after the decimal point) |

Big integers need no repair — they are preserved exactly (as `int`), the same
as `extract_json`.

**Truncation** (a response cut off at a token limit) is first-class: open
containers are closed, a dangling key with no value is dropped, `incomplete` is
set to `True`, and the final `truncated` repair names the brackets it closed
(e.g. `closed 2 unterminated containers: ] }`).

`RepairResult` fields: `value`, `repairs` (tuple, in order), `repaired`
(`== bool(repairs)`), `incomplete`. `schema=` validates the repaired value with
`validate_schema`.

## Repair contract

`repair_json` makes four promises. They hold for every input and are checked by
property tests and a fuzz target (`repair_contract`). "Repaired text" means the
canonical JSON of the returned value.

1. **Valid JSON is untouched.** Strict JSON in gives an equal value, an empty
   `repairs` list and `incomplete == False`.
2. **Idempotent.** Repairing the repaired text gives the same text and reports
   no repairs.
3. **Deterministic.** The same input always gives the same value and the same
   ordered `repairs`.
4. **Every change is listed.** Each fix-up, including truncation, appears in
   `repairs`. One documented exception: content after the first complete value
   is ignored without an entry (see "document-oriented" above).

`repair_json` runs in time linear in the input size.

### Differential check

`benches/repair_differential.py` runs a seeded set of inputs (generated valid
JSON, the same JSON with one model-style defect, and shapes reported upstream
as "corrupts valid JSON") through beacon and, when installed, the
`json_repair` package, and checks each against promises 1 to 3. Run with
`--cases 3000 --seed 0` against `json_repair` 0.64.2:

| Library | valid inputs changed | not idempotent | nondeterministic | raised on mangled input |
| --- | --- | --- | --- | --- |
| beacon | 0 of 3,015 | 0 of 3,000 | 0 | 652 of 3,000 |
| json_repair | 85 of 3,015 | 0 of 3,000 | 0 | 0 |

All 85 `json_repair` cases are the valid document `""` (an empty string),
which it returns as empty output. beacon raises `MalformedOutputError` where it
cannot repair the input without guessing; `json_repair` always returns
something. The run says nothing about which repair of broken input is "right",
only whether the contract holds. A 400-case run is part of the test suite.
## parse_partial

```python
parse_partial(text) -> PartialResult
```

Streaming's counterpart to `repair_json`: parse an **incomplete JSON prefix** —
the text held while a response is still arriving — into the best value so far,
and report whether it is a whole value yet. It is strict JSON (no fix-ups, no
log) tolerant of exactly one thing: **truncation**. Open containers and strings
are closed, a dangling object key with no value is dropped, and an unfinished
trailing number or literal is left out. For near-JSON use `repair_json`; for
JSON embedded in prose call `extract_json` first.

It never raises (except `TypeError` on a non-`str`): text that is not JSON yet
yields `value=None` with `complete=False`. It is **stateless** — feed each
growing buffer in again from the start, and successive prefixes of a value
converge to that value at the final prefix.

`PartialResult` fields: `value` (the structure parsed so far, closed),
`complete` (`True` iff the whole input is one JSON value, ignoring trailing
whitespace), `consumed` (code points consumed into `value`), `in_progress`
(JSON Pointers of the values that may still change: the open containers from
the root down, then a cut-off string or a number touching the end of the
text; empty when `complete`). A value not listed is final, so a UI can render
it without waiting for the rest.

Promises (tested and fuzzed):

- An unfinished value is never reported as final. `complete` is `False` until
  the whole value has arrived, and `in_progress` lists every value that may
  still change.
- It never invents structure. Text that is not JSON gives `None`, never `{}`.
- Total work is linear in the input length.

```python
>>> parse_partial('{"title": "Done", "body": "Hel').in_progress
('', '/body')
```

```python
>>> r = parse_partial('{"intent": "canc')
>>> r.value, r.complete
({'intent': 'canc'}, False)
```

## parse_tool_call

```python
parse_tool_call(text) -> {"name": str, "arguments": dict}
parse_tool_calls(text, *, include_format=False) -> list[dict]
```

Formats are tried in tiers; the first tier that finds anything wins. Tier 4 (model chat templates) is tried only when tiers 1 to 3 found nothing or failed, so every input that parsed before parses identically:

| Tier | Format id | Example |
| --- | --- | --- |
| 1 tagged | `hermes` | `<tool_call>{"name": "f", "arguments": {...}}</tool_call>` |
| | `bracket` | `[TOOL_CALL]name=f;args={...}[/TOOL_CALL]` or `[TOOL_CALL]{json}[/TOOL_CALL]` |
| | `mistral` | `[TOOL_CALLS] [{"name": "f", "arguments": {...}}]`, `[TOOL_CALLS]f[ARGS]{...}` |
| | `llama` | `<\|python_tag\|>{"name": "f", "parameters": {...}}`, `<\|python_tag\|>tool.call(k=v)` |
| | `xml_invoke` | `<invoke name="f"><parameter name="k">v</parameter></invoke>` |
| 2 JSON | `json` | `{"name", "arguments"\|"parameters"\|"input"\|"args"}`, `{"type": "tool_use", ...}`, `{"function": {...}}`, `{"tool_calls": [...]}`, `{"function_call": {...}}`, or an array of calls |
| 3 call syntax | `python` | `search(query="rust", limit=5)` |
| 4 model templates | `harmony` | gpt-oss: `<\|channel\|>commentary to=functions.f <\|constrain\|>json<\|message\|>{...}<\|call\|>` |
|  | `deepseek` | DeepSeek V3: `<｜tool▁call▁begin｜>function<｜tool▁sep｜>f` + fenced JSON; V3.1/V3.2: `<｜tool▁call▁begin｜>f<｜tool▁sep｜>{...}<｜tool▁call▁end｜>` |
|  | `kimi` | Kimi K2: `<\|tool_call_begin\|>functions.f:0<\|tool_call_argument_begin\|>{...}<\|tool_call_end\|>` |
|  | `glm` | GLM 4.5/4.7: `<tool_call>f<arg_key>k</arg_key><arg_value>v</arg_value></tool_call>` |
|  | `qwen_xml` | Qwen3-Coder: `<tool_call>\n<function=f>\n<parameter=k>\nv\n</parameter>\n</function>\n</tool_call>` (one or more per message; a value that parses as JSON is JSON, else a string; whitespace around values is trimmed) |

Details:

* Within tier 1, calls are returned in text order. Within tier 4, the first format whose markers appear decides, in the order listed; a malformed call in it raises `MalformedOutputError`.
* MiniMax M2 (`xml_invoke`), Granite `<|tool_call|>[...]` (`json`) and Llama 4 `[f(a=1)]` (`python`) are read by the existing tiers.
* JSON objects only count as calls when they have a call shape. For the plain
  `name` + arguments shape, only `name`, one arguments key, and `id`, `type`,
  `call_id`, `index` may be present. `{"name": "Alice", "age": 3}` is data,
  not a call.
* `arguments` given as a JSON **string** (OpenAI) is parsed strictly and must
  be an object.
* `<parameter>` values in `xml_invoke` that parse as strict JSON become JSON
  values; anything else is a string (XML entities decoded).
* Python call syntax supports keyword arguments only. Values may be Python or
  JSON literals: strings in either quote style, numbers,
  `True`/`False`/`None`/`true`/`false`/`null`, lists, tuples (→ lists),
  and dicts with string keys. A call is only recognised if its parentheses
  are empty or start with `name=`. So `f(x)` in prose is not a call, and
  `search('rust')` counts as *no tool call*.
* `parse_tool_call` raises `tool_call.multiple` if there is more than one.

## validate_schema

```python
validate_schema(instance, schema, *, dialect="beacon", assert_formats=False) -> None  # raises SchemaValidationError
schema_errors(instance, schema, *, dialect="beacon", assert_formats=False) -> list[{"path", "keyword", "message"}]
Schema(schema, *, dialect="beacon", assert_formats=False)  # compiled once; options fixed at compile time
```

JavaScript takes the options as an object: `schemaErrors(x, s, {dialect: '2020-12', assertFormats: true})`,
`new Schema(s, {dialect: '2020-12'})`. The C ABI has
`beacon_schema_errors_dialect(instance, schema, dialect)`. Any other dialect
name raises a plain `ValueError` in Python (it has no `.code`) and throws a
`BeaconError` with code `schema.invalid_dialect` in JS; the C ABI reports the
same code. Passing options that differ from a compiled
`Schema`'s own also raises `ValueError` / throws.

**Supported keywords** (JSON Schema 2020-12 subset): `$ref` (local `#...`
pointers only), `$defs`, `definitions`, `type`, `enum`, `const`, `minLength`,
`maxLength`, `pattern`, `minimum`, `maximum`, `exclusiveMinimum`,
`exclusiveMaximum`, `multipleOf`, `minItems`, `maxItems`, `uniqueItems`,
`prefixItems`, `items`, `contains`, `minContains`, `maxContains`, `required`,
`dependentRequired`, `minProperties`, `maxProperties`, `propertyNames`,
`properties`, `patternProperties`, `additionalProperties`, `allOf`, `anyOf`,
`oneOf`, `not`, `if`/`then`/`else`, boolean schemas.

**Ignored annotations:** `$schema`, `$id`, `$comment`, `$anchor`, `title`,
`description`, `default`, `examples`, `deprecated`, `readOnly`, `writeOnly`,
`format`, `contentEncoding`, `contentMediaType`, `contentSchema`,
`discriminator`, `$vocabulary`, and every vendor key starting with `x-` (since
2.1, in both dialects).

**Any other keyword raises `SchemaError`** under the default `dialect="beacon"`
(code `schema.invalid`, for example `unsupported schema keyword "foo" at '#'`).
OpenAPI's `nullable` raises `SchemaError` in both dialects with code
`schema.nullable` and a message that gives the JSON Schema form, such as
`{"type": ["string", "null"]}`. The schema is checked fully before validation,
so a bad schema fails for every instance. As part of the `x-*` change, a `$ref`
into a subtree under an `x-*` key is checked and compiled the same way (under
2020-12 so is a `$ref` into any position the walk skips, such as OpenAPI's
`components`). Under the default dialect other schemas keep their 2.0 results.

**`dialect="2020-12"`** (opt-in) follows JSON Schema draft 2020-12 more closely:

* Unknown keywords are annotations instead of errors. `$dynamicRef` is still
  rejected (not implemented).
* `pattern` and `patternProperties` are ECMA-262 regexes compiled with the `u`
  flag, so look-around, backreferences and `\p{…}` work; `\d` and `\w` are
  ASCII-only, as in JavaScript. The `u` flag also applies JavaScript's strict
  escape rules: identity escapes such as `\:` or `\-` outside a class are
  rejected with `SchemaError` (write `:` or `\x3a`).
* `$ref: "#name"` resolves a `$anchor`. `$anchor` names are global to the
  document, not scoped to a `$id`: two anchors with the same name anywhere in
  the schema raise `SchemaError`, as does a missing one.
* `$id` does not change the base URI for `$ref`; refs that rely on it are unsupported.
* A local `$ref` fragment is percent-decoded before it is read as a JSON Pointer (RFC 6901 §6), so
  `#/$defs/percent%25field` finds the key `percent%field`. The default dialect reads the fragment as written.
* `unevaluatedItems` is supported. It sees items evaluated by `prefixItems`,
  `items`, `contains` and by passing in-place applicators (`$ref`, `allOf`,
  `anyOf`, `oneOf`, `if`/`then`/`else`). Its errors come after
  `unevaluatedProperties`.
* **Step limit.** A pattern longer than 1,000 characters, or one that needs
  more than 10,000,000 regex engine steps on a single string, raises `SchemaError` with code `schema.pattern_limit` instead of
  running for ever. A step is one executed instruction, one start position tried, or one character scanned or compared; lookarounds, successful or not, count like any other work. The budget covers every start position
  and lookaround of that string. The limit counts steps and never reads a clock, so the
  same pattern and input always fail the same way. For example `^(a+)+$` on
  `"aaa…a!"` (30 `a`s) hits it at once. Anchor patterns and avoid nested
  quantifiers to stay well inside it. The step budget is per string and per
  pattern, and backtracking memory is bounded by it. An `$anchor` inside a
  skipped subtree (`x-*`, unknown keywords) cannot be a `$ref` target. The
  engine and the step counts are frozen
  within a minor version, so a pattern that passes keeps passing until the
  next minor release.

**Conformance.** `dialect="2020-12"` runs the official
[JSON-Schema-Test-Suite](https://github.com/json-schema-org/JSON-Schema-Test-Suite) (draft 2020-12, top-level files,
commit `2196a531f341776adcf2e32601621d6db5c03c15`) in CI: **1,145 of 1,265 tests pass (90.5%)**. The other 120 are
skipped for two documented limits: `$dynamicRef` (not implemented, 44 tests) and 76 tests that need `$id`-based
reference resolution or another document. Of those 76, 38 are same-document refs addressed by `$id` or URN. The other
38 refer to another document: 31 in `refRemote.json`, plus the 2020-12 metaschema (`defs.json`, `ref.json`), a detached
`$dynamicAnchor` document (`dynamicRef.json`) and a custom `$schema` metaschema (`vocabulary.json`). `$id` base-URI
resolution is not implemented in 2.1.
Two independent oracles agree with beacon on the same schemas: `jsonschema` (Python, hypothesis-generated instances)
and `boon` (Rust). The one known disagreement is `multipleOf` on floats beyond 2^53, which beacon reads as the decimal
the number is written as. The list of skipped tests is `tests/json_schema_suite_skip.txt`.

**`format` is an annotation by default**, so `{"type": "string", "format":
"email"}` accepts any string. With `assert_formats=True` (either dialect) these
formats are checked by hand-written ASCII checks that follow their RFCs:
`date`, `time`, `date-time` (RFC 3339; leap seconds only at 23:59:60 UTC),
`email` (RFC 5321 mailbox, including quoted local parts and address literals),
`ipv4` (no leading zeros), `ipv6` (RFC 4291, no zone index), `uuid`, `uri`
(RFC 3986 absolute URI) and `json-pointer` (RFC 6901). Any other format is
accepted. A failure is reported with keyword `format`.

Semantics:

* **No coercion.** `"42"` is not a number. `True` is not an integer. `1.0` *is*
  an integer (JSON Schema rule).
* String lengths count code points. `pattern` is unanchored, as in JSON
  Schema. Under the default dialect it uses Rust regex syntax (no look-around
  or backreferences, linear time); under `dialect="2020-12"` it is ECMA-262.
* `multipleOf` is exact for decimals (`0.3` is a multiple of `0.1`).
* `enum`/`const`/`uniqueItems` use JSON equality (`1 == 1.0`, key order
  ignored, `True != 1`).
* Combined depth of schema nesting, `$ref` hops and instance nesting is
  limited to 256 (a cyclic `$ref` raises `SchemaError`).

**Error order** at each node: `$ref` → `type` (on failure, nothing else is
checked at that node) → `enum`, `const` → string / number / array / object
keywords → `allOf`, `anyOf`, `oneOf`, `not`, `if`/`then`/`else`. Object
keywords run in the order `required` → `dependentRequired` →
`min/maxProperties` → `propertyNames`, then members in **instance key order**
(`properties`, `patternProperties`, `additionalProperties`). Array items go in
index order.

**Unions.** If an `anyOf`/`oneOf` fails and every branch but one failed only
on `type` at the value itself, that remaining branch's errors are reported.
This is the branch the value was evidently meant for, as with
`Optional[Model]`. Otherwise one summary error is reported.

`SchemaValidationError.errors` holds the list. `str(error)` is:

```
2 schema violations:
  - /intent: "explode" is not one of ["cancel", "refund", "question"]
  - /confidence: 1.5 is greater than the maximum of 1
```

## normalize

```python
normalize(text, *, form="NFKC", strip_accents=False, lowercase=False,
          remove_control=True, remove_zero_width=True,
          collapse_whitespace=True, preserve_newlines=False, strip=True) -> str
```

Steps, always in this order:

1. Unicode normalization: `form` = `"NFC"`, `"NFD"`, `"NFKC"`, `"NFKD"` or `None`.
2. `strip_accents`: decompose, drop combining marks (General Category M),
   re-apply `form`. Meant for Latin-script text: it also removes vowel signs
   in scripts such as Devanagari.
3. `lowercase`: full Unicode default case mapping (locale-independent; `İ` →
   `i̇`, final sigma handled).
4. `remove_control`: drop category Cc except whitespace.
5. `remove_zero_width`: drop U+200B, U+2060, U+FEFF. ZWJ/ZWNJ (emoji, Indic
   scripts) and bidi marks are kept.
6. `collapse_whitespace`: each run of Unicode whitespace becomes one space.
   With `preserve_newlines`, a run that contains a line break becomes `\n`.
7. `strip`: trim leading/trailing whitespace.

`beacon.UNICODE_VERSION` reports the Unicode version of the tables.

## hash_content

```python
hash_content(value, *, length=16) -> str
```

BLAKE3 over the canonical encoding documented in
[determinism_guarantees.md](determinism_guarantees.md#canonical-encoding-used-by-hash_content).
`length` is 1–64 hex characters. Dict keys are sorted, list order matters,
and types are distinguished. Supports `None`, `bool`, `int` (any size), `float`
(all NaNs equal), `str`, `bytes`, `list`, `tuple` (same as list), and `dict`
with `str` keys. Subclasses such as `str`-enums hash as their base type.

## redact / detect_pii

```python
redact(text, *, policy="default", exclude=(), patterns=None, terms=None,
       replacement="[REDACTED:{label}]") -> str
detect_pii(text, *, policy="default", exclude=(), patterns=None, terms=None)
    -> list[{"label", "start", "end", "text"}]
```

| Label | Detects | Validation |
| --- | --- | --- |
| `private_key` | PEM `-----BEGIN … PRIVATE KEY-----` blocks | |
| `jwt` | `eyJ….eyJ….sig` | |
| `bearer_token` | the token after `Bearer` | |
| `api_key` | OpenAI `sk-…`, Anthropic `sk-ant-…`, GitHub `ghp_…`/`github_pat_…`, Slack `xox?-…`, Google `AIza…`, Stripe `sk_live_…`, Hugging Face `hf_…` | |
| `aws_access_key` | `AKIA…`/`ASIA…` | |
| `email` | addresses, including internationalized local parts | |
| `credit_card` | 13–19 digits, optional spaces/dashes | Luhn checksum |
| `ssn` | `NNN-NN-NNNN` | not 000/666/9xx area, 00 group, 0000 serial |
| `phone` | `+CC …` international (9–15 digits), `(NNN) NNN-NNNN` / `NNN-NNN-NNNN` | digit count, no adjacent digits/letters |
| `ipv6` | IPv6 addresses | parsed by `std::net::Ipv6Addr` |
| `ipv4` | dotted quads 0–255 | |

Policies: `default` = all except `ipv4`/`ipv6`; `strict` = all; `secrets` =
`private_key`, `jwt`, `bearer_token`, `api_key`, `aws_access_key`; `pii` =
`email`, `credit_card`, `ssn`, `phone`; `none`.

* `exclude`: built-in labels to turn off.
* `patterns`: `{label: regex}` (Rust regex syntax, compiled per call).
* `terms`: `{label: [terms]}` matched as whole words, ASCII
  case-insensitive, leftmost-longest.
* Labels must match `[a-z][a-z0-9_]*`.
* `replacement` may contain `{label}` and `{hash}` (first 8 hex digits of
  BLAKE3 of the matched text, so the same value always gets the same token)
  and `{{`/`}}`.

**Overlaps:** all matches are sorted by start, then longer first, then
priority (the table order above, then `patterns` in the order given, then
`terms`). A match is kept only if it doesn't overlap one already kept.

## extract_citations

```python
extract_citations(text, *, kinds=("numeric", "footnote", "url"))
    -> list[{"kind", "ref", "start", "end", "text"}]
```

Finds citation markers in model output, deterministically and without changing
the text (offsets are code points; `text[start:end]` is the match). Mirrors
`detect_pii`'s shape and mechanics.

| kind | matches | `ref` |
| --- | --- | --- |
| `numeric` | `[1]`, `[1, 2]`, `[1-3]` | the bracket contents, trimmed |
| `footnote` | Markdown `[^id]` | the id |
| `url` | inline `http`/`https` URLs | the URL (trailing sentence punctuation trimmed) |

`kinds` selects which to extract (default all three). Overlaps are resolved like
`detect_pii` — sorted by start, then longer first, then kind order — so a `[1]`
inside a URL is dropped in favour of the URL. Provider-agnostic (plain text in,
spans out); a helper for a provider's structured citation blocks belongs in that
integration, not here.

## detect_injection / scan_arguments

```python
detect_injection(text, *, policy="default")
    -> list[{"label", "severity", "start", "end", "text", "path"}]
scan_arguments(arguments, *, policy="default") -> list[...]   # same shape
```

Flags text — and tool-call arguments — that *look like* an injection attempt.
**This is a deterministic flag-only heuristic, not a security guarantee**: no
ML, no network. Expect false positives (ordinary prose contains `|`, `..` and
the word "ignore") and false negatives (any fixed ruleset can be evaded). It
flags; the caller decides. Do not use it as a sanitizer or an allow/deny gate on
its own.

| label | severity | matches |
| --- | --- | --- |
| `sql_injection` | high | `UNION SELECT`, `OR 1=1`, `'…'='…'` tautologies, `; DROP`/`DELETE`/…, `DROP TABLE` |
| `path_traversal` | high | `../`, `..\`, `..%2f`/`..%5c` runs |
| `shell_metacharacters` | medium | `$(…)`, `rm -rf`, `;`/`&&`/`\|\|` chained into a known command |
| `prompt_injection` | medium | common phrases: "ignore previous instructions", "reveal your system prompt", … |

`policy` is `"default"` (all labels) or `"none"`. Each finding carries a stable
`severity`; offsets are code points. `detect_injection` leaves `path` empty;
`scan_arguments` walks every string value of `arguments` (a parsed tool call's
args) and sets `path` to a JSON Pointer to that string, with offsets into it.
Overlapping matches are merged as in `detect_pii`.

## retry

```python
retry.classify(error, *, attempt=1, policy=RetryPolicy()) -> RetryDecision
retry.backoff_delay(attempt, *, policy=RetryPolicy()) -> float
retry.call(fn, *args, policy=..., sleep=time.sleep, on_retry=None, **kwargs)
```

`RetryDecision(action, reason, delay_seconds, attempt, retryable)`, where
`action` is a `RetryAction` and `reason` a `RetryReason` (both `str` enums).

Classification order:

1. **Status code** (`status_code`, `status`, `http_status`, or
   `response.status_code`; or a bare `int` passed as `error`):
   408 timeout · 409 conflict · 429 rate_limit · 503/529 overloaded ·
   other 5xx server_error · 401/403 auth_error · 404 not_found ·
   400/422 bad_request · 413 request_too_large · other 4xx client_error.
2. **Class names in the MRO** (most-derived first, any module), e.g.
   `RateLimitError`, `OverloadedError`, `APITimeoutError`, `ReadTimeout`,
   `TimeoutError`, `APIConnectionError`, `ConnectionError`,
   `AuthenticationError`, `BadRequestError`, `NotFoundError`,
   `ResourceExhausted`, `ServiceUnavailable`, `DeadlineExceeded`.
3. Otherwise `unknown_error`.

Retryable reasons: rate_limit, overloaded, server_error, timeout,
connection_error, conflict. `action` is `RETRY` only if the reason is
retryable and `attempt < policy.max_attempts`.

**Delay**: a numeric `retry-after-ms` or `retry-after` response header is
used if present, capped at `max_delay_ms`. HTTP-date values are ignored,
since using them would need the clock. Otherwise
`min(max_delay_ms, base_delay_ms · 2^(attempt-1))` minus jitter. Jitter is
`blake3(jitter_key ‖ 0x00 ‖ attempt) mod (span + 1)`, where `span =
delay · jitter_percent / 100`. All arithmetic is in integer milliseconds.

`RetryPolicy(max_attempts=5, base_delay_ms=1000, max_delay_ms=60000,
jitter_percent=20, jitter_key="")`.

## Pipeline / Block

```python
class Block:            # override run()
Pipeline(blocks, name="")
Pipeline.run(*args, **kwargs)
Pipeline.run_traced(*args, **kwargs) -> PipelineResult(output, steps)
```

The first block receives the arguments, and each later block receives the
previous output. Plain callables are wrapped automatically. `run_traced`
records `hash_content` of every step's input and output (`None` if not
hashable). `PipelineResult.trace()` returns plain dicts ready for
`assert_snapshot`.

`Pipeline.arun` / `Pipeline.arun_traced` are the async counterparts: a block
whose output is awaitable is awaited, so a pipeline can mix synchronous blocks
with a coroutine one (e.g. an LLM call). Synchronous blocks run inline.

## Async (`beacon.aio`)

```python
from beacon import aio
data = await aio.extract_json(text, schema=schema)
```

`beacon.aio` mirrors every block in the core with an `await`-able coroutine of
the same name and signature (`aio.extract_json`, `aio.repair_json`,
`aio.parse_partial`, `aio.validate_schema`, `aio.redact`,
`aio.extract_citations`, `aio.detect_injection`, …). Each runs its synchronous counterpart
on a worker thread via `asyncio.to_thread`, so the event loop keeps serving
other tasks while beacon works and no caller needs `run_in_executor`. Results,
errors and determinism are identical to the sync API. In synchronous code, call
the functions in `beacon` directly — the blocks are fast and CPU-bound, so the
thread hop only pays off when you are already on an event loop.

## Error codes

Codes are stable (see the compatibility rules in
[determinism_guarantees.md](determinism_guarantees.md)).

| Code | Raised by | Exception |
| --- | --- | --- |
| `json.unexpected_end` | truncated JSON | `MalformedOutputError` |
| `json.unterminated_string` | string never closed | `MalformedOutputError` |
| `json.expected_value` | e.g. `NaN`, unquoted words, non-JSON fence | `MalformedOutputError` |
| `json.expected_key` | unquoted or single-quoted key | `MalformedOutputError` |
| `json.expected_colon` | missing `:` | `MalformedOutputError` |
| `json.expected_comma` | missing `,` | `MalformedOutputError` |
| `json.trailing_comma` | `[1,]`, `{"a":1,}` | `MalformedOutputError` |
| `json.invalid_literal` | `tru`, `True`, `None` | `MalformedOutputError` |
| `json.invalid_number` | `01`, `1.`, `.5` | `MalformedOutputError` |
| `json.number_out_of_range` | `1e999` | `MalformedOutputError` |
| `json.invalid_escape` | `"\q"` | `MalformedOutputError` |
| `json.invalid_unicode_escape` | bad `\u` digits | `MalformedOutputError` |
| `json.lone_surrogate` | unpaired `\ud800` | `MalformedOutputError` |
| `json.control_character` | raw newline in a string | `MalformedOutputError` |
| `json.duplicate_key` | `{"a":1,"a":2}` | `MalformedOutputError` |
| `json.too_deep` | > 512 levels | `MalformedOutputError` |
| `json.trailing_characters` | extra text in a JSON fence | `MalformedOutputError` |
| `json.not_found` | no JSON at all | `NoJSONFoundError` |
| `extract_json.multiple_candidates` | `select="only"` | `MalformedOutputError` |
| `tool_call.not_found` | no call | `NoToolCallFoundError` |
| `tool_call.multiple` | `parse_tool_call` with > 1 call | `MalformedOutputError` |
| `tool_call.invalid_name` | empty / non-string name | `MalformedOutputError` |
| `tool_call.invalid_arguments` | arguments not an object / bad JSON string | `MalformedOutputError` |
| `tool_call.ambiguous_arguments` | two arguments keys | `MalformedOutputError` |
| `tool_call.unrecognized` | tagged content that isn't a call | `MalformedOutputError` |
| `tool_call.positional_argument` | `f(q=1, 2)` | `MalformedOutputError` |
| `tool_call.duplicate_argument` | `f(q=1, q=2)` | `MalformedOutputError` |
| `tool_call.invalid_event` | `ToolCallAccumulator`: a tool-call event field has the wrong type, or refers to a call that never started | `MalformedOutputError` |
| `tool_call.invalid_provider` | `ToolCallAccumulator`: unknown provider name | `ValueError` |
| `tool_call.duplicate_key`, `tool_call.expected_key`, `tool_call.expected_colon`, `tool_call.expected_comma`, `tool_call.expected_value`, `tool_call.unterminated_string`, `tool_call.invalid_escape`, `tool_call.unexpected_end`, `tool_call.trailing_characters`, `tool_call.too_deep` | call-syntax literals | `MalformedOutputError` |
| `template.unmatched_close`, `template.unterminated`, `template.nested_brace`, `template.empty_name`, `template.format_spec`, `template.invalid_name`, `template.unknown_conversion` | template syntax | `TemplateSyntaxError` |
| `template.missing_variable` | strict mode | `MissingVariableError` |
| `template.extra_variable` | strict mode | `ExtraVariableError` |
| `schema.validation_failed` | instance invalid | `SchemaValidationError` |
| `schema.invalid` | schema invalid / unsupported | `SchemaError` |
| `schema.nullable` | OpenAPI `nullable` in a schema | `SchemaError` |
| `schema.pattern_limit` | `dialect="2020-12"` pattern over 1,000 characters or 10,000,000 regex engine steps | `SchemaError` |
| `schema.invalid_dialect` | unknown `dialect` name | `ValueError` (Python: no `.code`; JS and C ABI: this code) |
| `snapshot.mismatch`, `snapshot.missing` | snapshot tests | `SnapshotMismatchError` |
| `openai.no_content`, `openai.unknown_tool` | OpenAI integration | `MalformedOutputError` |

Invalid arguments (`select`, `kind`, `escape`, `form`, `policy`, `length`,
`RetryPolicy` fields, custom labels and patterns, citation `kinds`
(`citations.invalid_kind`), injection `policy` (`injection.invalid_policy`))
raise `ValueError`, and unsupported value types raise `TypeError`.
`parse_partial` never raises on content — it closes a truncated prefix instead.
