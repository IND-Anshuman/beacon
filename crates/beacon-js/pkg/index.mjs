// Typed facade over the wasm-bindgen output. The low-level exports in
// `beacon_js.js` take/return JSON text (so output is byte-identical to the
// Python package); this wraps them into idiomatic functions that accept and
// return JavaScript values. Throws the same Error objects (with a `.code`).

import initWasm, * as wasm from './beacon_js.js';

let readyPromise;

/**
 * Load the WebAssembly module. Call once and `await` it before using any
 * function. In Node you may call `init()` with no argument (it reads the
 * bundled `.wasm`); in the browser it fetches the bundled `.wasm`.
 */
export async function init(input) {
  if (readyPromise) return readyPromise;
  if (input === undefined && typeof process !== 'undefined' && process.versions && process.versions.node) {
    const { readFile } = await import('node:fs/promises');
    input = await readFile(new URL('./beacon_js_bg.wasm', import.meta.url));
  }
  readyPromise = input === undefined ? initWasm() : initWasm({ module_or_path: input });
  await readyPromise;
  return readyPromise;
}

const parse = (s) => JSON.parse(s);

export function extractJson(text, { select = 'first', kind = 'auto', required = true } = {}) {
  return parse(wasm.extractJson(text, select, kind, required));
}

export function extractJsonDetailed(text, { select = 'first', kind = 'auto' } = {}) {
  return parse(wasm.extractJsonDetailed(text, select, kind));
}

export function repairJson(text) {
  return parse(wasm.repairJson(text));
}

export function parsePartial(text) {
  return parse(wasm.parsePartial(text));
}

export function parseToolCall(text) {
  return parse(wasm.parseToolCall(text, false));
}

export function parseToolCalls(text, { includeFormat = false } = {}) {
  return parse(wasm.parseToolCalls(text, includeFormat));
}

export function validateSchema(instance, schema) {
  wasm.validateSchema(JSON.stringify(instance), JSON.stringify(schema));
}

export function schemaErrors(instance, schema) {
  return parse(wasm.schemaErrors(JSON.stringify(instance), JSON.stringify(schema)));
}

export function normalize(text, opts = {}) {
  const {
    form = 'NFKC',
    stripAccents = false,
    lowercase = false,
    removeControl = true,
    removeZeroWidth = true,
    collapseWhitespace = true,
    preserveNewlines = false,
    strip = true,
  } = opts;
  return wasm.normalize(
    text,
    form,
    stripAccents,
    lowercase,
    removeControl,
    removeZeroWidth,
    collapseWhitespace,
    preserveNewlines,
    strip,
  );
}

export function hashContent(value, { length = 16 } = {}) {
  return wasm.hashContent(JSON.stringify(value), length);
}

export function cacheKey(parts, { length = 32 } = {}) {
  if (!Array.isArray(parts) || parts.length === 0) {
    throw new Error('cacheKey requires a non-empty array of parts');
  }
  return wasm.cacheKey(JSON.stringify(parts), length);
}

export function redact(text, { policy = 'default', replacement = '[REDACTED:{label}]' } = {}) {
  return wasm.redact(text, policy, replacement);
}

export function detectPii(text, { policy = 'default' } = {}) {
  return parse(wasm.detectPii(text, policy));
}

export function template(source, variables = {}, { escape = 'xml', strict = true } = {}) {
  return wasm.template(source, JSON.stringify(variables), escape, strict);
}

export function templateVariables(source) {
  return parse(wasm.templateVariables(source));
}

export function extractCitations(text, { kinds = ['numeric', 'footnote', 'url'] } = {}) {
  return parse(wasm.extractCitations(text, JSON.stringify(kinds)));
}

export function detectInjection(text, { policy = 'default' } = {}) {
  return parse(wasm.detectInjection(text, policy));
}

export function scanArguments(args, { policy = 'default' } = {}) {
  return parse(wasm.scanArguments(JSON.stringify(args), policy));
}

export function retryClassify({
  typeNames = [],
  status = null,
  retryAfter = null,
  retryAfterMs = null,
  attempt,
  maxAttempts = 5,
  baseDelayMs = 1000,
  maxDelayMs = 60000,
  jitterPercent = 20,
  jitterKey = '',
}) {
  return parse(
    wasm.retryClassify(
      JSON.stringify(typeNames),
      status,
      retryAfter,
      retryAfterMs,
      attempt,
      maxAttempts,
      baseDelayMs,
      maxDelayMs,
      jitterPercent,
      jitterKey,
    ),
  );
}

export function retryBackoffMs({
  attempt,
  maxAttempts = 5,
  baseDelayMs = 1000,
  maxDelayMs = 60000,
  jitterPercent = 20,
  jitterKey = '',
}) {
  return wasm.retryBackoffMs(attempt, maxAttempts, baseDelayMs, maxDelayMs, jitterPercent, jitterKey);
}

// ------------------------------------------------------------------ streaming
//
// The three streaming engines run in the Rust core and do work proportional to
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
  #native = new wasm.JsonStream();
  #text = new ChunkText();
  #last = null;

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
 * Redact PII and secrets over a stream without ever emitting a secret across a
 * chunk boundary. Each `feed` returns the text now safe to emit (often `''`);
 * `close()` flushes the rest. The concatenation of everything returned equals
 * `redact(wholeText)` for any chunking, as long as no match is longer than
 * `maxSecretLen` characters (code points).
 */
export class StreamRedactor {
  #native;
  #text = new ChunkText();

  constructor({ policy = 'default', replacement = '[REDACTED:{label}]', maxSecretLen = 1024 } = {}) {
    if (!Number.isSafeInteger(maxSecretLen) || maxSecretLen < 1) {
      throw new RangeError('maxSecretLen must be an integer >= 1');
    }
    this.#native = new wasm.RedactStream(policy, replacement, maxSecretLen);
  }

  feed(chunk) {
    if (this.#native.closed) throw closedError('StreamRedactor');
    return this.#native.feed(this.#text.take(chunk));
  }

  close() {
    let out = '';
    if (!this.#native.closed) {
      const rest = this.#text.rest();
      if (rest) out = this.#native.feed(rest);
    }
    return out + this.#native.close();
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

/** Yield redacted, safe-to-emit text from a stream of chunks. */
export async function* streamRedact(chunks, opts = {}) {
  const redactor = new StreamRedactor(opts);
  for await (const chunk of chunks) {
    const piece = redactor.feed(chunk);
    if (piece) yield piece;
  }
  const tail = redactor.close();
  if (tail) yield tail;
}

/** Yield each tool call from a stream of chunks as it completes. */
export async function* streamToolCalls(chunks, opts = {}) {
  const detector = new StreamToolCalls(opts);
  for await (const chunk of chunks) yield* detector.feed(chunk);
  yield* detector.close();
}
