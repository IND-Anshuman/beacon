// Cross-language parity runner. Reads a JSON array of calls from stdin
//   [{ "id": "...", "fn": "extractJson", "args": [ ... ] }, ...]
// and writes { id: { ok: "<string result>" } | { err: "<code>" } } to stdout.
// It calls the LOW-LEVEL wasm exports (which return beacon's canonical JSON
// text), so results can be compared byte-for-byte against the Python package.
//
// Two wasm modules, as shipped: the slim `beacon-stream` engine (extract,
// repair, partial, tool calls, JSON and tool-call streams, provider tool-call
// accumulator) and the `llm-beacon` blocks. Engine calls go to the slim module;
// everything else (including the schema ops such as schemaErrorsDialect) to
// llm-beacon's.
import { readFileSync } from 'node:fs';
import initWasm, * as blocks from '../../crates/beacon-js/pkg/beacon_js.js';
import initSlim, * as slim from '../../crates/beacon-stream-js/pkg/beacon_stream.js';

await initWasm({
  module_or_path: readFileSync(new URL('../../crates/beacon-js/pkg/beacon_js_bg.wasm', import.meta.url)),
});
await initSlim({
  module_or_path: readFileSync(new URL('../../crates/beacon-stream-js/pkg/beacon_stream_bg.wasm', import.meta.url)),
});

const ENGINE = new Set([
  'extractJson',
  'extractJsonDetailed',
  'repairJson',
  'parsePartial',
  'parseToolCall',
  'parseToolCalls',
]);
const wasm = new Proxy(blocks, {
  get: (target, name) => (ENGINE.has(name) ? slim[name] : target[name]),
});

// Streaming ops drive the low-level stream classes and assemble the canonical
// transcript from their own canonical JSON output (no JS re-serialization of
// values): one step per feed, then the close.
const transcript = (steps) => `[${steps.join(', ')}]`;
const STREAMS = {
  streamJson(chunks) {
    const s = new slim.JsonStream();
    const step = (update) => {
      const buffered = Number(JSON.parse(update).buffered);
      const head = update.slice(0, update.lastIndexOf(', "buffered": '));
      return `${head}, "value": ${s.valueAt(buffered)}}`;
    };
    const steps = chunks.map((c) => step(s.feed(c)));
    steps.push(step(s.close()));
    return transcript(steps);
  },
  streamRedact(chunks, policy, replacement, maxSecretLen) {
    const s = new blocks.RedactStream(policy, replacement, maxSecretLen);
    const pieces = [...chunks.map((c) => s.feed(c)), s.close()];
    // canonical string encoding, by beacon's own serializer
    return slim.extractJson(JSON.stringify(pieces), 'first', 'array', true);
  },
  streamToolCalls(chunks, includeFormat) {
    const s = new slim.ToolCallStream(includeFormat);
    return transcript([...chunks.map((c) => s.feed(c)), s.close()]);
  },
  // One step per push, then the finish: what completed (or the error code),
  // then partial(). Events are passed as the JSON text in the corpus.
  toolCallAccumulate(provider, events) {
    const acc = new slim.ToolCallAccumulator(provider);
    const step = (run) => {
      let head;
      try {
        head = `"completed": ${run()}`;
      } catch (e) {
        if (!e || typeof e.code !== 'string') throw e;
        head = `"error": ${JSON.stringify(e.code)}`;
      }
      return `{${head}, "partial": ${acc.partial()}}`;
    };
    const steps = events.map((e) => step(() => acc.push(e)));
    steps.push(step(() => acc.finish()));
    return transcript(steps);
  },
};

const calls = JSON.parse(readFileSync(0, 'utf8'));
const out = {};
for (const { id, fn, args } of calls) {
  try {
    const result = STREAMS[fn] ? STREAMS[fn](...args) : wasm[fn](...args);
    out[id] = { ok: result === undefined ? '' : String(result) };
  } catch (e) {
    out[id] = { err: e && typeof e.code === 'string' ? e.code : `${e}` };
  }
}
process.stdout.write(JSON.stringify(out));
