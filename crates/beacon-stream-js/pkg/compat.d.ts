// Types for `beacon-stream/compat`: drop-in shims for `jsonrepair` and `partial-json`.
import type { JsonValue } from './index';

export declare const Allow: Readonly<{
  STR: 0x1;
  NUM: 0x2;
  ARR: 0x4;
  OBJ: 0x8;
  NULL: 0x10;
  BOOL: 0x20;
  NAN: 0x40;
  INFINITY: 0x80;
  _INFINITY: 0x100;
  INF: 0x180;
  SPECIAL: 0x1f0;
  ATOM: 0x1f3;
  COLLECTION: 0xc;
  ALL: 0x1ff;
}>;

/** Repair near-JSON and return a compact JSON string. Throws if unrepairable. */
export declare function jsonrepair(text: string): string;

/** Parse a JSON prefix, dropping incomplete values whose type is not in `allow`. */
export declare function parse(str: string, allow?: number): JsonValue;
export declare const parseJSON: typeof parse;
