// Typed facade over the wasm-bindgen output. The low-level exports in
// `beacon_js.js` take/return JSON text (so output is byte-identical to the
// Python package); this wraps them into idiomatic functions that accept and
// return JavaScript values. Throws the same Error objects (with a `.code`).
//
// The engine (extract, repair, partial parsing, tool calls, JSON and tool-call
// streams) lives in the slim `beacon-stream` package and is re-exported from
// here, so there is only one copy of its classes and wasm.

import { init as initEngine } from 'beacon-stream';
import initWasm, * as wasm from './beacon_js.js';

export {
  StreamParser,
  StreamToolCalls,
  StreamUpdate,
  ToolCallAccumulator,
  extractJson,
  extractJsonDetailed,
  parsePartial,
  parseToolCall,
  parseToolCalls,
  repairJson,
  streamJson,
  streamToolCalls,
} from 'beacon-stream';

let readyPromise;

/**
 * Load the WebAssembly modules: first the `beacon-stream` engine (which loads
 * its own bundled `.wasm`), then this package's. Call once and `await` it
 * before using any function. In Node you may call `init()` with no argument
 * (it reads the bundled `.wasm`); in the browser it fetches the bundled
 * `.wasm`. `input` is for the `llm-beacon` wasm only, never the engine's.
 */
export async function init(input) {
  if (readyPromise) return readyPromise;
  readyPromise = load(input);
  return readyPromise;
}

async function load(input) {
  await initEngine();
  if (input === undefined && typeof process !== 'undefined' && process.versions && process.versions.node) {
    const { readFile } = await import('node:fs/promises');
    input = await readFile(new URL('./beacon_js_bg.wasm', import.meta.url));
  }
  await (input === undefined ? initWasm() : initWasm({ module_or_path: input }));
}

const parse = (s) => JSON.parse(s);

/**
 * A schema checked and compiled once (keywords, `$ref`s, regexes), for repeated
 * validation. Throws a `BeaconError` (`schema.invalid`) for a bad schema. Call
 * `free()` to release the wasm memory early; otherwise it is reclaimed with the
 * object. `opts` (`{dialect, assertFormats}`) is fixed at compile time.
 */
export class Schema {
  constructor(schema, opts = {}) {
    const { dialect = 'beacon', assertFormats = false } = opts;
    this._json = JSON.stringify(schema);
    this._handle = new wasm.CompiledSchemaHandle(this._json, dialect, assertFormats);
    this.dialect = dialect;
    this.assertFormats = assertFormats;
  }

  /** A copy of the schema this was compiled from. */
  get schema() {
    return JSON.parse(this._json);
  }

  free() {
    this._handle.free();
  }
}

// A compiled Schema keeps its own options; refuse conflicting ones.
function checkOptions(schema, opts) {
  const { dialect = 'beacon', assertFormats = false } = opts;
  const isDefault = dialect === 'beacon' && assertFormats === false;
  if (!isDefault && (dialect !== schema.dialect || assertFormats !== schema.assertFormats)) {
    throw new Error(
      `this Schema was compiled with dialect=${JSON.stringify(schema.dialect)}, ` +
        `assertFormats=${schema.assertFormats}; pass the options to new Schema(...) instead`,
    );
  }
}

export function validateSchema(instance, schema, opts = {}) {
  if (schema instanceof Schema) {
    checkOptions(schema, opts);
    wasm.validateCompiled(JSON.stringify(instance), schema._handle);
  } else {
    const { dialect = 'beacon', assertFormats = false } = opts;
    wasm.validateSchema(JSON.stringify(instance), JSON.stringify(schema), dialect, assertFormats);
  }
}

export function schemaErrors(instance, schema, opts = {}) {
  if (schema instanceof Schema) {
    checkOptions(schema, opts);
    return parse(wasm.compiledErrors(JSON.stringify(instance), schema._handle));
  }
  const { dialect = 'beacon', assertFormats = false } = opts;
  return parse(wasm.schemaErrors(JSON.stringify(instance), JSON.stringify(schema), dialect, assertFormats));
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
// `StreamParser`, `StreamToolCalls` and the `stream*` generators come from
// `beacon-stream`. Only the redaction stream is here. It runs in the Rust core
// and does work proportional to each new chunk. `feed` accepts a string or
// UTF-8 bytes (a `Uint8Array`, e.g. from `fetch().body`); bytes may split a
// multi-byte character anywhere, and so may a string split inside a surrogate
// pair: the incomplete tail is held until the next chunk (the same rule
// `beacon-stream` applies; it does not export its helper, hence this copy).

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
