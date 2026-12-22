// Node ESM test for the `beacon-stream/compat` shims (jsonrepair, partial-json).
import assert from 'node:assert/strict';
import * as beacon from '../pkg/index.mjs';
import { Allow, jsonrepair, parse, parseJSON } from '../pkg/compat.mjs';

await beacon.init();

// Allow bit values match partial-json.
assert.deepEqual(
  [Allow.STR, Allow.NUM, Allow.ARR, Allow.OBJ, Allow.NULL, Allow.BOOL, Allow.NAN, Allow.INFINITY],
  [0x1, 0x2, 0x4, 0x8, 0x10, 0x20, 0x40, 0x80],
);
assert.equal(Allow.SPECIAL, 0x1f0);
assert.equal(Allow.ATOM, 0x1f3);
assert.equal(Allow.COLLECTION, 0xc);
assert.equal(Allow.ALL, 0x1ff);

// jsonrepair
assert.equal(jsonrepair("{'a': 1,}"), '{"a":1}');
assert.equal(jsonrepair('[1, 2,'), '[1,2]');
assert.throws(() => jsonrepair(''));
assert.throws(() => jsonrepair('{}', { extra: true }), TypeError);
assert.throws(() => jsonrepair(42), TypeError);

// parse + Allow
assert.deepEqual(parse('{"a": 1, "b": [1, 2'), { a: 1, b: [1, 2] });
assert.deepEqual(parse('{"a": "xy'), { a: 'xy' });
assert.deepEqual(parseJSON('[1, 2'), [1, 2]);
assert.deepEqual(parse('{"a": 1, "b": "xy', Allow.ALL & ~Allow.STR), { a: 1 });
assert.deepEqual(parse('["a", "b', Allow.ALL & ~Allow.STR), ['a']);
assert.deepEqual(parse('[1, 2, 3', Allow.ALL & ~Allow.NUM), [1, 2]);
assert.deepEqual(parse('{"a": 1, "b": [1, 2', Allow.ALL & ~Allow.ARR), { a: 1 });
assert.deepEqual(parse('[1, {"a": 2', Allow.ALL & ~Allow.OBJ), [1]);
assert.throws(() => parse('"abc', Allow.ALL & ~Allow.STR), (e) => e.name === 'BeaconError');
assert.throws(() => parse(''), (e) => e.name === 'BeaconError');

console.log('compat: all assertions passed');
