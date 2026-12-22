// Typed facade over the wasm-bindgen output of the slim `beacon-stream`
// package. The low-level exports in `beacon_stream.js` take/return JSON text (so
// output is byte-identical to the Python package); this wraps them into
// idiomatic functions that accept and return JavaScript values. Throws the same
// Error objects (with a `.code`).

import initWasm, { initSync as initWasmSync } from './beacon_stream.js';
import * as wasm from './beacon_stream.js';

let ready = false;
let readyPromise;

function notReady() {
  const err = new Error('beacon-stream is not initialised: call `await init()` or `initSync()` before using it');
  err.name = 'BeaconError';
  err.code = 'beacon.not_initialized';
  return err;
}

const ensureReady = () => {
  if (!ready) throw notReady();
};

const nodeFs = () =>
  typeof process !== 'undefined' && process.versions && process.versions.node && process.getBuiltinModule
    ? process.getBuiltinModule('node:fs')
    : undefined;

/**
 * Load the WebAssembly module. Call once and `await` it before using any
 * function. In Node you may call `init()` with no argument (it reads the
 * bundled `.wasm`); in the browser it fetches the bundled `.wasm`.
 */
export async function init(input) {
  if (readyPromise) return readyPromise;
  if (input === undefined) {
    const fs = nodeFs();
    if (fs) input = await fs.promises.readFile(new URL('./beacon_stream_bg.wasm', import.meta.url));
  }
  readyPromise = (input === undefined ? initWasm() : initWasm({ module_or_path: input })).then((out) => {
    ready = true;
    return out;
  });
  return readyPromise;
}

/**
 * Load the WebAssembly module synchronously from bytes (a `BufferSource` or a
 * compiled `WebAssembly.Module`). With no argument, Node reads the bundled
 * `.wasm`. This is what lets `require('beacon-stream')` work without a promise.
 */
export function initSync(bytes) {
  if (ready) return;
  if (bytes === undefined) {
    const fs = nodeFs();
    if (!fs) throw new TypeError('initSync() needs the .wasm bytes outside Node: pass them as the argument');
    bytes = fs.readFileSync(new URL('./beacon_stream_bg.wasm', import.meta.url));
  }
  initWasmSync({ module: bytes });
  ready = true;
  readyPromise = Promise.resolve();
}

const parse = (s) => JSON.parse(s);

export function extractJson(text, { select = 'first', kind = 'auto', required = true } = {}) {
  ensureReady();
  return parse(wasm.extractJson(text, select, kind, required));
}

export function extractJsonDetailed(text, { select = 'first', kind = 'auto' } = {}) {
  ensureReady();
  return parse(wasm.extractJsonDetailed(text, select, kind));
}

export function repairJson(text) {
  ensureReady();
  return parse(wasm.repairJson(text));
}

export function parsePartial(text) {
  ensureReady();
  const { in_progress: inProgress, ...rest } = parse(wasm.parsePartial(text));
  return { ...rest, inProgress };
}

export function parseToolCall(text) {
  ensureReady();
  return parse(wasm.parseToolCall(text, false));
}

export function parseToolCalls(text, { includeFormat = false } = {}) {
  ensureReady();
  return parse(wasm.parseToolCalls(text, includeFormat));
}

// ------------------------------------------------------------------ streaming
//
// The two streaming engines run in the Rust core and do work proportional to
// each new chunk, so a long stream costs linear time. Each `feed` accepts a
// string or UTF-8 bytes (a `Uint8Array`, e.g. from `fetch().body`); bytes may
// split a multi-byte character anywhere, and so may a string split inside a
// surrogate pair: the incomplete tail is held until the next chunk.

class ChunkText {
  constructor() {
    this.decoder = null;
    this.high = '';
  }

  // Whole text for this chunk; an incomplete character is held back.
  take(chunk) {
    let text;
    if (typeof chunk === 'string') {
      text = chunk;
    } else if (chunk instanceof Uint8Array) {
      this.decoder ??= new TextDecoder('utf-8', { fatal: true });
      text = this.decoder.decode(chunk, { stream: true });
    } else {
      throw new TypeError(`chunk must be a string or Uint8Array, got ${chunk === null ? 'null' : typeof chunk}`);
    }
    text = this.high + text;
    this.high = '';
    const last = text.charCodeAt(text.length - 1);
    if (last >= 0xd800 && last <= 0xdbff) {
      this.high = text.slice(-1);
      text = text.slice(0, -1);
    }
    return text;
  }

  // What is still held at the end of the stream.
  rest() {
    const tail = (this.decoder ? this.decoder.decode() : '') + this.high;
    this.high = '';
    return tail;
  }
}

const closedError = (what) => {
  const err = new Error(`cannot feed a closed ${what}`);
  err.name = 'BeaconError';
  err.code = 'stream.closed';
  return err;
};

/**
 * The state after one `feed` (or `close`). `committed` holds the top-level
 * items that settled in this update (array elements, `[key, value]` object
 * members, or a final scalar), each reported once, in order. `value` (the best
 * value so far, as `parsePartial` of the buffer at this update) is computed
 * when first read, so streaming only `committed` items stays linear.
 */
export class StreamUpdate {
  #native;
  #buffered;
  #value;
  #hasValue = false;

  constructor(native, state) {
    this.#native = native;
    this.#buffered = state.buffered;
    this.complete = state.complete;
    this.consumed = state.consumed;
    this.committed = state.committed;
    Object.freeze(this);
  }

  get value() {
    if (!this.#hasValue) {
      this.#value = parse(this.#native.valueAt(this.#buffered));
      this.#hasValue = true;
    }
    return this.#value;
  }

  toJSON() {
    return { value: this.value, complete: this.complete, consumed: this.consumed, committed: this.committed };
  }
}

/**
 * Incremental JSON: feed chunks, collect each top-level item from an update's
 * `committed` the moment it settles; `close()` flushes the final item.
 * Chunk-boundary invariant: any split of the same text commits the same items.
 */
export class StreamParser {
  #native;
  #text = new ChunkText();
  #last = null;

  constructor() {
    ensureReady();
    this.#native = new wasm.JsonStream();
  }

  feed(chunk) {
    if (this.#native.closed) throw closedError('StreamParser');
    return this.#update(this.#native.feed(this.#text.take(chunk)));
  }

  close() {
    if (!this.#native.closed) {
      const rest = this.#text.rest();
      if (rest) this.#native.feed(rest);
    }
    return this.#update(this.#native.close());
  }

  #update(json) {
    this.#last = new StreamUpdate(this.#native, parse(json));
    return this.#last;
  }

  get value() {
    return this.#last ? this.#last.value : null;
  }

  get complete() {
    return this.#last ? this.#last.complete : false;
  }

  get consumed() {
    return this.#last ? this.#last.consumed : 0;
  }

  get closed() {
    return this.#native.closed;
  }
}

/**
 * Detect tool calls over a stream, emitting each once it has fully parsed, in
 * text order (never half-formed). The collected calls equal
 * `parseToolCalls(wholeText)` for any chunking of a single-format stream.
 */
export class StreamToolCalls {
  #native;
  #text = new ChunkText();

  constructor({ includeFormat = false } = {}) {
    ensureReady();
    this.#native = new wasm.ToolCallStream(Boolean(includeFormat));
  }

  feed(chunk) {
    if (this.#native.closed) throw closedError('StreamToolCalls');
    return parse(this.#native.feed(this.#text.take(chunk)));
  }

  close() {
    const out = [];
    if (!this.#native.closed) {
      const rest = this.#text.rest();
      if (rest) out.push(...parse(this.#native.feed(rest)));
    }
    out.push(...parse(this.#native.close()));
    return out;
  }

  get closed() {
    return this.#native.closed;
  }
}

/**
 * Yield each committed top-level item from a stream of chunks (an iterable or
 * async iterable of strings or `Uint8Array`s, e.g. a `ReadableStream`).
 */
export async function* streamJson(chunks) {
  const parser = new StreamParser();
  for await (const chunk of chunks) yield* parser.feed(chunk).committed;
  yield* parser.close().committed;
}

/** Yield each tool call from a stream of chunks as it completes. */
export async function* streamToolCalls(chunks, opts = {}) {
  const detector = new StreamToolCalls(opts);
  for await (const chunk of chunks) yield* detector.feed(chunk);
  yield* detector.close();
}

// ------------------------------------------------------------------ provider tool-call events

/**
 * Assemble tool calls from a model provider's streaming events. `provider` is
 * `'openai'` (Chat Completions chunks), `'openai_responses'` (Responses API
 * events), `'anthropic'` (Messages events) or `'gemini'`. `push(event)` takes
 * one parsed event (a plain object, as the provider sent it) and returns the
 * calls it completed, each `{ id, name, arguments, index }`; `finish()`
 * completes the rest; `partial()` lists every call so far with a `complete`
 * flag. Invalid argument JSON throws a `BeaconError` with code
 * `tool_call.invalid_arguments`.
 */
export class ToolCallAccumulator {
  #native;

  constructor(provider) {
    ensureReady();
    if (typeof provider !== 'string') throw new TypeError(`provider must be a string, got ${typeof provider}`);
    this.#native = new wasm.ToolCallAccumulator(provider);
  }

  push(event) {
    if (this.#native.finished) {
      const err = new Error('cannot push to a finished ToolCallAccumulator');
      err.name = 'BeaconError';
      err.code = 'stream.closed';
      throw err;
    }
    if (event === null || typeof event !== 'object' || Array.isArray(event)) {
      const kind = event === null ? 'null' : Array.isArray(event) ? 'array' : typeof event;
      throw new TypeError(`event must be a plain object, got ${kind}`);
    }
    return parse(this.#native.push(JSON.stringify(event)));
  }

  partial() {
    return parse(this.#native.partial());
  }

  finish() {
    return parse(this.#native.finish());
  }

  get provider() {
    return this.#native.provider;
  }

  get finished() {
    return this.#native.finished;
  }
}
