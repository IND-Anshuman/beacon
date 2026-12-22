# llm-beacon

Turn messy LLM output into validated, testable data: strict JSON extraction,
tool-call parsing, JSON Schema validation, redaction and streaming parsers. This
is the WebAssembly / TypeScript build of [llm-beacon](https://github.com/IND-Anshuman/beacon).

Every function is the exact same `beacon-core` Rust code the Python package runs,
compiled to `wasm32`. The same input produces **byte-identical output** in Node,
the browser, and Python — proven by a shared cross-language golden corpus.

## Install

```sh
npm install llm-beacon
```

## Use

```js
import { init, extractJson, repairJson, parsePartial, detectInjection } from 'llm-beacon';

await init(); // load the wasm once

extractJson('The user wants this: {"intent": "cancel"}');
// => { intent: 'cancel' }

repairJson('{"a": 1, "b": 2,}').value;
// => { a: 1, b: 2 }

parsePartial('{"intent": "canc').value;
// => { intent: 'canc' }

detectInjection('1 OR 1=1').map((f) => f.label);
// => ['sql_injection']
```

Errors are thrown as `Error` objects whose `code` property is beacon's stable
error code (e.g. `json.unterminated_string`).

## Streaming

Parse, redact and detect tool calls over a stream as it arrives, in linear time.
Chunks may be strings or UTF-8 bytes (`Uint8Array`, e.g. `fetch().body`), split
anywhere — even inside a character:

```js
import { init, streamJson, streamRedact, StreamParser } from 'llm-beacon';

await init();

const res = await fetch(url);
for await (const item of streamJson(res.body)) handle(item); // each array element as it settles

let safe = '';
for await (const piece of streamRedact(['my email is al', 'ice@example.com now'])) safe += piece;
// 'my email is [REDACTED:email] now' (a split secret is never emitted)

const parser = new StreamParser();
parser.feed('{"total": 3, "items": [1').value; // { total: 3, items: [1] }
```

`streamToolCalls` / `StreamToolCalls` emit each tool call once it has fully
parsed. Same results as the Python `stream_*` functions, byte for byte.

## Vercel AI SDK

A duck-typed adapter (no dependency on `ai`) normalizes Vercel AI SDK results and
tool calls, matching the behavior of beacon's Python framework adapters:

```js
import { init } from 'llm-beacon';
import { validatedToolCalls, parseOutput } from 'llm-beacon/vercel';

await init();

// generateText result -> [{ name, arguments }], validated against your schemas
validatedToolCalls(result, { search: { type: 'object', required: ['q'] } });

// generateText / generateObject result -> validated structured output
parseOutput(result, { schema });
```

A call to an unknown tool throws an `Error` with `code: 'vercel.unknown_tool'`;
schema violations carry the offending value as `.raw`.

## API

`extractJson`, `extractJsonDetailed`, `repairJson`, `parsePartial`,
`parseToolCall`, `parseToolCalls`, `validateSchema`, `schemaErrors`,
`normalize`, `hashContent`, `cacheKey`, `redact`, `detectPii`, `template`,
`templateVariables`, `extractCitations`, `detectInjection`, `scanArguments`,
`retryClassify`, `retryBackoffMs`; streaming: `StreamParser`, `StreamRedactor`,
`StreamToolCalls`, `streamJson`, `streamRedact`, `streamToolCalls`, `ToolCallAccumulator`. Full TypeScript types are bundled. The
Vercel AI SDK adapter is at `llm-beacon/vercel`.

## License

MIT
