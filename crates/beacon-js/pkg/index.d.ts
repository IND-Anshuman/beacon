// Typed public API for llm-beacon (the WebAssembly build of beacon-core).
// Deterministic building blocks for AI pipelines; same input -> same output,
// byte-identical to the Python package.

// The engine (extract, repair, partial parsing, tool calls, JSON and tool-call
// streams) comes from the `beacon-stream` package and is re-exported here.
import type { Chunk, JsonValue } from 'beacon-stream';
export type {
  Chunk,
  Committed,
  CompletedCall,
  Extraction,
  JsonValue,
  Kind,
  PartialCall,
  PartialResult,
  Provider,
  Repair,
  RepairResult,
  Select,
  ToolCall,
} from 'beacon-stream';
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
export type Escape = 'xml' | 'json' | 'none';
export type Form = 'NFC' | 'NFD' | 'NFKC' | 'NFKD';
export type RedactPolicy = 'default' | 'strict' | 'secrets' | 'pii' | 'none';
export type CitationKind = 'numeric' | 'footnote' | 'url';
export type InjectionPolicy = 'default' | 'none';

export interface SchemaViolation {
  path: string;
  keyword: string;
  message: string;
}

export interface PiiFinding {
  label: string;
  start: number;
  end: number;
  text: string;
}

export interface Citation {
  kind: CitationKind;
  ref: string;
  start: number;
  end: number;
  text: string;
}

export interface InjectionFinding {
  label: string;
  severity: string;
  start: number;
  end: number;
  text: string;
  path: string;
}

export interface RetryDecision {
  retry: boolean;
  reason: string;
  delay_ms: number;
  attempt: number;
}

/** A thrown error carries beacon's stable `code`. */
export interface BeaconError extends Error {
  code: string;
}

/**
 * Load the WebAssembly modules once before calling any function: this awaits
 * `beacon-stream`'s `init()` (which loads its own wasm), then loads the
 * `llm-beacon` wasm. `input` is the `llm-beacon` wasm only; it is never passed
 * to `beacon-stream`.
 */
export function init(input?: BufferSource | WebAssembly.Module | URL | Request | Response): Promise<unknown>;

/**
 * Validation options. `dialect: 'beacon'` (default) rejects keywords beacon does not implement;
 * `'2020-12'` treats them as annotations, reads `pattern` as ECMA-262 with a deterministic step
 * limit, and adds `$anchor` and `unevaluatedItems`. `x-*` keys are annotations in both.
 * `assertFormats: true` checks `format` (date, time, date-time, email, ipv4, ipv6, uuid, uri,
 * json-pointer). Any other dialect throws `BeaconError` (`schema.invalid_dialect`).
 */
export interface SchemaOptions {
  dialect?: 'beacon' | '2020-12';
  assertFormats?: boolean;
}

/** A schema checked and compiled once, for repeated validation. Throws `BeaconError` (`schema.invalid`) for a bad schema. */
export class Schema {
  constructor(schema: JsonValue, opts?: SchemaOptions);
  /** A copy of the schema this was compiled from. */
  readonly schema: JsonValue;
  readonly dialect: 'beacon' | '2020-12';
  readonly assertFormats: boolean;
  /** Release the wasm memory early. */
  free(): void;
}
export function validateSchema(instance: JsonValue, schema: JsonValue | Schema, opts?: SchemaOptions): void;
export function schemaErrors(instance: JsonValue, schema: JsonValue | Schema, opts?: SchemaOptions): SchemaViolation[];
export function normalize(
  text: string,
  opts?: {
    form?: Form | null;
    stripAccents?: boolean;
    lowercase?: boolean;
    removeControl?: boolean;
    removeZeroWidth?: boolean;
    collapseWhitespace?: boolean;
    preserveNewlines?: boolean;
    strip?: boolean;
  },
): string;
export function hashContent(value: JsonValue, opts?: { length?: number }): string;
export function cacheKey(parts: JsonValue[], opts?: { length?: number }): string;
export function redact(text: string, opts?: { policy?: RedactPolicy; replacement?: string }): string;
export function detectPii(text: string, opts?: { policy?: RedactPolicy }): PiiFinding[];
export function template(source: string, variables?: Record<string, string | number | boolean>, opts?: { escape?: Escape; strict?: boolean }): string;
export function templateVariables(source: string): string[];
export function extractCitations(text: string, opts?: { kinds?: CitationKind[] }): Citation[];
export function detectInjection(text: string, opts?: { policy?: InjectionPolicy }): InjectionFinding[];
export function scanArguments(args: JsonValue, opts?: { policy?: InjectionPolicy }): InjectionFinding[];
export function retryClassify(opts: {
  typeNames?: string[];
  status?: number | null;
  retryAfter?: string | null;
  retryAfterMs?: string | null;
  attempt: number;
  maxAttempts?: number;
  baseDelayMs?: number;
  maxDelayMs?: number;
  jitterPercent?: number;
  jitterKey?: string;
}): RetryDecision;
export function retryBackoffMs(opts: {
  attempt: number;
  maxAttempts?: number;
  baseDelayMs?: number;
  maxDelayMs?: number;
  jitterPercent?: number;
  jitterKey?: string;
}): number;

// ------------------------------------------------------------------ streaming

/** Streaming redaction: the concatenated output equals `redact(wholeText)`. */
export declare class StreamRedactor {
  constructor(opts?: { policy?: RedactPolicy; replacement?: string; maxSecretLen?: number });
  /** Append a chunk; returns the newly safe-to-emit redacted text (often `''`). */
  feed(chunk: Chunk): string;
  /** Flush and redact the remaining tail. Idempotent. */
  close(): string;
  readonly closed: boolean;
}

/** Yield safe-to-emit redacted text from a (sync or async) stream of chunks. */
export function streamRedact(
  chunks: Iterable<Chunk> | AsyncIterable<Chunk>,
  opts?: { policy?: RedactPolicy; replacement?: string; maxSecretLen?: number },
): AsyncGenerator<string, void, undefined>;
