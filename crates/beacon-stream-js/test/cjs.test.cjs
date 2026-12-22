// CommonJS path: `require('beacon-stream')` (Node >= 20.19 require(esm)).
'use strict';
const assert = require('node:assert/strict');
const b = require('../pkg/index.cjs');

// Before init: a clear BeaconError, not a crash on an undefined wasm export.
assert.throws(
  () => b.repairJson('{}'),
  (e) => e instanceof Error && e.name === 'BeaconError' && e.message.includes('initSync'),
);
assert.throws(
  () => new b.StreamParser(),
  (e) => e.name === 'BeaconError' && e.message.includes('initSync'),
);

b.initSync();
assert.equal(b.parsePartial('{"a": [1').complete, false);
assert.deepEqual(b.repairJson('{a:1,}').value, { a: 1 });
console.log('cjs: all assertions passed');
