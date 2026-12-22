// Typed public API for beacon-stream (the slim WebAssembly build of beacon's
// engine). Same input -> same output, byte-identical to the Python package.

export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };

export type Select = 'first' | 'last' | 'largest' | 'only';
export type Kind = 'auto' | 'any' | 'object' | 'array';

export interface Extraction {
  value: JsonValue;
  start: number;
  end: number;
  source: string;
  candidates: number;
}

export interface Repair {
  kind: string;
  at: number;
  detail: string;
}

export interface RepairResult {
  value: JsonValue;
  repairs: Repair[];
  incomplete: boolean;
}

export interface PartialResult {
  value: JsonValue;
  complete: boolean;
  consumed: number;
  /**
   * JSON Pointers of the values that may still change as more text arrives:
   * the open containers from the root down, then a cut-off string. Empty when
   * `complete`. Anything not listed is final.
   */
  inProgress: string[];
}

export interface ToolCall {
  name: string;
  arguments: Record<string, JsonValue>;
  format?: string;
}

/** A thrown error carries beacon's stable `code`. */
export interface BeaconError extends Error {
  code: string;
}

/** Load the WebAssembly module once before calling any function. */
export function init(input?: BufferSource | WebAssembly.Module | URL | Request | Response): Promise<unknown>;
/** Load the module synchronously from bytes (Node: reads the bundled `.wasm` when omitted). */
export function initSync(bytes?: BufferSource | WebAssembly.Module): void;

export function extractJson(text: string, opts?: { select?: Select; kind?: Kind; required?: boolean }): JsonValue;
export function extractJsonDetailed(text: string, opts?: { select?: Select; kind?: Kind }): Extraction;
export function repairJson(text: string): RepairResult;
export function parsePartial(text: string): PartialResult;
export function parseToolCall(text: string): ToolCall;
export function parseToolCalls(text: string, opts?: { includeFormat?: boolean }): ToolCall[];

// ------------------------------------------------------------------ streaming

/** A chunk of a stream: text, or UTF-8 bytes (which may split a character). */
export type Chunk = string | Uint8Array;

/** A committed item: an array element / final scalar, or an object member `[key, value]`. */
export type Committed = JsonValue | [string, JsonValue];

/** The state after one `feed` (or `close`). `value` is computed when first read. */
export declare class StreamUpdate {
  private constructor();
  /** The best value so far: `parsePartial` of the buffer at this update. */
  readonly value: JsonValue;
  readonly complete: boolean;
  /** Code points parsed into `value`. */
  readonly consumed: number;
  /** Top-level items that settled in this update, each reported once, in order. */
  readonly committed: Committed[];
  toJSON(): { value: JsonValue; complete: boolean; consumed: number; committed: Committed[] };
}

/** Incremental JSON over a stream; linear in the stream length. */
export declare class StreamParser {
  /** Append a chunk. Throws a `BeaconError` with code `stream.closed` after `close()`. */
  feed(chunk: Chunk): StreamUpdate;
  /** End the stream and flush the final item. Idempotent. */
  close(): StreamUpdate;
  readonly value: JsonValue;
  readonly complete: boolean;
  readonly consumed: number;
  readonly closed: boolean;
}

/** Streaming tool-call detection: each call is emitted once it has fully parsed. */
export declare class StreamToolCalls {
  constructor(opts?: { includeFormat?: boolean });
  feed(chunk: Chunk): ToolCall[];
  close(): ToolCall[];
  readonly closed: boolean;
}

/** Yield each committed top-level item from a (sync or async) stream of chunks. */
export function streamJson(chunks: Iterable<Chunk> | AsyncIterable<Chunk>): AsyncGenerator<Committed, void, undefined>;
/** Yield each tool call from a (sync or async) stream of chunks as it completes. */
export function streamToolCalls(
  chunks: Iterable<Chunk> | AsyncIterable<Chunk>,
  opts?: { includeFormat?: boolean },
): AsyncGenerator<ToolCall, void, undefined>;

// ------------------------------------------------------------------ provider tool-call events

/** A provider whose streaming events `ToolCallAccumulator` reads. */
export type Provider = 'openai' | 'openai_responses' | 'anthropic' | 'gemini';

/** A tool call whose arguments are complete and parsed. */
export interface CompletedCall {
  /** The provider's call id (`id` / `call_id`), or `null` if it sent none. */
  id: string | null;
  name: string;
  arguments: Record<string, JsonValue>;
  /** `tool_calls[].index` (OpenAI), `output_index` (Responses), block `index` (Anthropic), arrival number (Gemini). */
  index: number;
}

/** A call as seen by `partial()`: in-progress arguments are a partial JSON value. */
export interface PartialCall {
  id: string | null;
  name: string;
  arguments: JsonValue;
  index: number;
  /** Whether the call has completed (and was returned by `push`/`finish`). */
  complete: boolean;
}

/** Assembles tool calls from a provider's streaming events; linear in the bytes received. */
export declare class ToolCallAccumulator {
  /** Throws a `BeaconError` for an unknown provider. */
  constructor(provider: Provider);
  /** Read one event (a parsed plain object); returns the calls it completed. */
  push(event: Record<string, unknown>): CompletedCall[];
  /** Every call so far, in arrival order. */
  partial(): PartialCall[];
  /** End the stream: complete every call still open. */
  finish(): CompletedCall[];
  readonly provider: Provider;
  readonly finished: boolean;
}
