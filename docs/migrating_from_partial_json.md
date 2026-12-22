# Migrating from partial-json / json_repair / jsonrepair

Three popular libraries cover the same ground as beacon's `repair_json` and `parse_partial`. beacon ships look-alike modules so migrating is a one-line import change. They are thin wrappers over beacon's own functions, so every result comes from the same deterministic engine.

| You use | Change the import to |
| --- | --- |
| Python `partial-json-parser` | `from beacon_stream.compat.partial_json import loads, Allow` (or `beacon.compat.partial_json`) |
| Python `json_repair` | `from beacon_stream.compat.json_repair import repair_json, loads` (or `beacon.compat.json_repair`) |
| npm `jsonrepair` | `import { jsonrepair } from 'beacon-stream/compat'` |
| npm `partial-json` | `import { parse, Allow } from 'beacon-stream/compat'` |

In JavaScript, call `await init()` (or `initSync()`) from `beacon-stream` once before using the shims. The same subpath is available from `llm-beacon/compat`.

```python
from beacon_stream.compat.partial_json import loads, Allow

loads('{"a": 1, "b": "xy', Allow.ALL - Allow.STR)   # {'a': 1}
```

## Intentional differences

beacon is stricter than the libraries it replaces. These differences are deliberate.

### partial-json-parser / partial-json

- **Invalid or empty input raises.** beacon raises `MalformedOutputError` (a `ValueError`; a `BeaconError` with a `code` in JavaScript). It never returns `{}` or `None` silently for text it could not read.
- **Disallowed types are dropped, never guessed.** If an `Allow` bit forbids an incomplete value of that type, the incomplete trailing value is removed, together with its key in an object. An incomplete container of a forbidden type is removed whole. If nothing is left, the call raises.
- **A trailing number is always treated as possibly incomplete.** With `Allow.NUM` off, `[1, 2, 3` gives `[1, 2]`.
- **`NaN`, `Infinity` and `-Infinity` are not JSON.** `Allow.NAN`, `Allow.INFINITY` and the combined flags keep their bit values, but beacon does not parse these tokens.
- **A truncated top-level literal such as `nul` raises** instead of completing to `None`.
- **No `parse_constant` or custom decoder hooks.** Python also accepts `allow_partial=` as an alias of `allow`.

### json_repair (Python)

- **Only `return_objects` and `ensure_ascii` are supported.** Any other keyword (`skip_json_loads`, `logging`, `stream_stable`, `chunk_length`, `json_fd`, `strict`) raises `TypeError` naming it. Nothing is ignored.
- **No JSON means an error.** Empty input or prose with no JSON raises `NoJSONFoundError`; `json_repair` returns `""`.
- **Document-oriented.** beacon repairs the JSON value at the start of the text. For JSON inside prose, call `extract_json` first.
- **Repairs are deterministic and listed.** The shim returns only the value. To see every change, call beacon's `repair_json(text).repairs` directly.
- **Output is `json.dumps(value, ensure_ascii=False)`**, so spacing follows `json.dumps` defaults.

### jsonrepair (npm)

- **Compact output.** The result is `JSON.stringify` of the repaired value. `jsonrepair` preserves the input's whitespace; beacon does not.
- **No options.** `jsonrepair(text)` takes exactly one argument. A second argument throws `TypeError`.
- **Throws on unrepairable input**, as `jsonrepair` does, with a `BeaconError` carrying a `code`.
- **Repairs follow beacon's list**, not `jsonrepair`'s. For example, beacon reads `NaN` and `Infinity` as `null` and records the change, and it does not strip surrounding prose.

## When to move on from the shims

The shims return plain values. For repair logs, positions, streaming (`StreamParser`) and stable error codes, use `repair_json`, `parse_partial` and the streaming API directly. See [repair_json](blocks_reference.md) and [parse_partial](blocks_reference.md).
