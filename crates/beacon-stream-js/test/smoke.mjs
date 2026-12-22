// Node ESM smoke test for the slim `beacon-stream` package.
import assert from 'node:assert/strict';
import * as beacon from '../pkg/index.mjs';

await beacon.init();

assert.deepEqual(beacon.repairJson('{a:1,}').value, { a: 1 });
assert.equal(beacon.parseToolCalls('<tool_call>{"name":"f","arguments":{}}</tool_call>').length, 1);
assert.throws(
  () => beacon.extractJson('x'),
  (e) => e.name === 'BeaconError' && e.code === 'json.not_found',
);
assert.deepEqual(beacon.extractJson('here: {"intent": "cancel"} done'), { intent: 'cancel' });
assert.equal(beacon.parsePartial('{"a": [1').complete, false);

const EXPECTED = [
  'StreamParser',
  'StreamToolCalls',
  'StreamUpdate',
  'ToolCallAccumulator',
  'extractJson',
  'extractJsonDetailed',
  'init',
  'initSync',
  'parsePartial',
  'parseToolCall',
  'parseToolCalls',
  'repairJson',
  'streamJson',
  'streamToolCalls',
];
assert.deepEqual(Object.keys(await import('../pkg/index.mjs')).sort(), [...EXPECTED].sort());

console.log('smoke: all assertions passed');
