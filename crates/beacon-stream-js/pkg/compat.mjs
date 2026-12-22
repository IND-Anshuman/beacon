// Drop-in shims: `jsonrepair` (npm `jsonrepair`) and `parse` + `Allow` (npm
// `partial-json`), built on beacon-stream's repairJson and parsePartial.
// Call `await init()` (or `initSync()`) from 'beacon-stream' first.

import { parsePartial, repairJson } from './index.mjs';

/** Bit flags naming which incomplete value types may appear (same bits as partial-json). */
export const Allow = Object.freeze({
  STR: 0x1,
  NUM: 0x2,
  ARR: 0x4,
  OBJ: 0x8,
  NULL: 0x10,
  BOOL: 0x20,
  NAN: 0x40,
  INFINITY: 0x80,
  _INFINITY: 0x100,
  INF: 0x180,
  SPECIAL: 0x1f0,
  ATOM: 0x1f3,
  COLLECTION: 0xc,
  ALL: 0x1ff,
});

function malformed(message, code, position) {
  const err = new Error(message);
  err.name = 'BeaconError';
  err.code = code;
  err.position = position;
  return err;
}

/**
 * Repair near-JSON and return it as a JSON string. Throws when the input has
 * no JSON value to repair. Unlike `jsonrepair`, the output is the compact
 * `JSON.stringify` of the repaired value (whitespace is not preserved).
 */
export function jsonrepair(text) {
  if (arguments.length > 1) {
    throw new TypeError('jsonrepair() takes exactly one argument (text); options are not supported');
  }
  if (typeof text !== 'string') throw new TypeError(`text must be a string, got ${text === null ? 'null' : typeof text}`);
  return JSON.stringify(repairJson(text).value);
}

const TOKEN = /[A-Za-z0-9+\-.]+$/;

// Offset where the trailing incomplete value of a disallowed type starts, or -1.
function cutOffset(text, allow) {
  const stack = [];
  const expectKey = [];
  let inStr = false;
  let esc = false;
  let strStart = 0;
  let strIsKey = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (inStr) {
      if (esc) esc = false;
      else if (ch === '\\') esc = true;
      else if (ch === '"') inStr = false;
      continue;
    }
    const top = stack.length ? stack[stack.length - 1][0] : '';
    if (ch === '"') {
      inStr = true;
      strStart = i;
      strIsKey = top === '{' && expectKey[expectKey.length - 1];
    } else if (ch === '{' || ch === '[') {
      stack.push([ch, i]);
      expectKey.push(ch === '{');
    } else if (ch === '}' || ch === ']') {
      if (stack.length) {
        stack.pop();
        expectKey.pop();
      }
    } else if (ch === ':' && top === '{') {
      expectKey[expectKey.length - 1] = false;
    } else if (ch === ',' && top === '{') {
      expectKey[expectKey.length - 1] = true;
    }
  }
  const cuts = [];
  for (const [ch, start] of stack) {
    if (!(allow & (ch === '{' ? Allow.OBJ : Allow.ARR))) cuts.push(start);
  }
  if (inStr) {
    if (!strIsKey && !(allow & Allow.STR)) cuts.push(strStart);
  } else if (stack.length) {
    const m = TOKEN.exec(text);
    if (m) {
      const tok = m[0];
      const c = tok[0];
      if (tok === 'true' || tok === 'false' || tok === 'null') {
        // complete literal
      } else if ((c >= '0' && c <= '9') || c === '-') {
        if (!(allow & Allow.NUM)) cuts.push(m.index);
      } else if (c === 't' || c === 'f') {
        if (!(allow & Allow.BOOL)) cuts.push(m.index);
      } else if (c === 'n') {
        if (!(allow & Allow.NULL)) cuts.push(m.index);
      }
    }
  }
  return cuts.length ? Math.min(...cuts) : -1;
}

// Remove a trailing comma, or a key left without its value, after a cut.
function dropDangling(text) {
  text = text.trimEnd();
  while (text.endsWith(',') || text.endsWith(':')) {
    const colon = text.endsWith(':');
    text = text.slice(0, -1).trimEnd();
    if (colon && text.endsWith('"')) {
      let j = text.length - 2;
      for (; j >= 0; j--) {
        if (text[j] !== '"') continue;
        let k = j - 1;
        let n = 0;
        while (k >= 0 && text[k] === '\\') {
          n++;
          k--;
        }
        if (n % 2 === 0) break;
      }
      text = text.slice(0, Math.max(j, 0)).trimEnd();
    }
  }
  return text;
}

/**
 * Parse a JSON prefix, dropping incomplete values whose type is not in `allow`
 * (default `Allow.ALL`). Throws a `BeaconError` on invalid or empty input.
 */
export function parse(str, allow = Allow.ALL) {
  if (typeof str !== 'string') throw new TypeError(`str must be a string, got ${str === null ? 'null' : typeof str}`);
  let result = parsePartial(str);
  if (result.complete) return result.value;
  const cut = cutOffset(str, allow);
  if (cut >= 0) {
    str = dropDangling(str.slice(0, cut));
    if (!str) throw malformed('incomplete JSON: nothing is parseable with the given allow flags', 'compat.partial_json.nothing_allowed', cut);
    result = parsePartial(str);
    if (result.complete) return result.value;
  }
  if (result.value === null) throw malformed('invalid or empty JSON: no value could be parsed', 'compat.partial_json.invalid', 0);
  return result.value;
}

/** Alias of `parse` (the name `partial-json` also exports). */
export const parseJSON = parse;
