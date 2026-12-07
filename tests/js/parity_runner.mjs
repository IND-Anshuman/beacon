// Cross-language parity runner. Reads a JSON array of calls from stdin
//   [{ "id": "...", "fn": "extractJson", "args": [ ... ] }, ...]
// and writes { id: { ok: "<string result>" } | { err: "<code>" } } to stdout.
// It calls the LOW-LEVEL wasm exports (which return beacon's canonical JSON
// text), so results can be compared byte-for-byte against the Python package.
import { readFileSync } from 'node:fs';
import initWasm, * as wasm from '../../crates/beacon-js/pkg/beacon_js.js';

const wasmUrl = new URL('../../crates/beacon-js/pkg/beacon_js_bg.wasm', import.meta.url);
await initWasm({ module_or_path: readFileSync(wasmUrl) });

// Streaming ops drive the low-level stream classes and assemble the canonical
// transcript from their own canonical JSON output (no JS re-serialization of
// values): one step per feed, then the close.
const transcript = (steps) => `[${steps.join(', ')}]`;
const STREAMS = {
  streamJson(chunks) {
    const s = new wasm.JsonStream();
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
    const s = new wasm.RedactStream(policy, replacement, maxSecretLen);
    const pieces = [...chunks.map((c) => s.feed(c)), s.close()];
    // canonical string encoding, by beacon's own serializer
    return wasm.extractJson(JSON.stringify(pieces), 'first', 'array', true);
  },
  streamToolCalls(chunks, includeFormat) {
    const s = new wasm.ToolCallStream(includeFormat);
    return transcript([...chunks.map((c) => s.feed(c)), s.close()]);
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
