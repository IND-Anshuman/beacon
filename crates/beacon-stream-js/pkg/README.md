# beacon-stream

The slim engine of [llm-beacon](https://www.npmjs.com/package/llm-beacon): streaming JSON,
partial parsing, tool-call parsing, JSON repair and JSON extraction for LLM output, as a small
WebAssembly build of `beacon-core`. Output is byte-identical to the Python package.

```js
import { init, repairJson, streamJson } from 'beacon-stream';

await init(); // or initSync() (also what you want from CommonJS)
repairJson('{a:1,}').value; // { a: 1 }

for await (const item of streamJson(chunks)) console.log(item);
```

Exports: `init`, `initSync`, `extractJson`, `extractJsonDetailed`, `repairJson`, `parsePartial`,
`parseToolCall`, `parseToolCalls`, `StreamParser`, `StreamToolCalls`, `StreamUpdate`, `streamJson`,
`streamToolCalls`, `ToolCallAccumulator` (provider streaming events). Requires Node 20.19 or newer for `require('beacon-stream')`.

Need schema validation, redaction, templating or hashing as well? Use `llm-beacon`.
