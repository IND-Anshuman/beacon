// Node ESM test for the engine streams in the slim npm facade: each must agree
// with its batch function for any chunking (strings split anywhere, UTF-8 bytes
// split anywhere), plus the lazy update value, errors and linear time.
import assert from 'node:assert/strict';
import * as beacon from '../pkg/index.mjs';

await beacon.init();

const {
  StreamParser,
  StreamToolCalls,
  StreamUpdate,
  parsePartial,
  parseToolCalls,
  streamJson,
  streamToolCalls,
} = beacon;

// Deterministic xorshift, so failures reproduce.
let seed = 0x2545f491;
const rand = (n) => {
  seed ^= seed << 13;
  seed ^= seed >>> 17;
  seed ^= seed << 5;
  return (seed >>> 0) % n;
};

const randomSplit = (text, pieces) => {
  const cuts = new Set([0, text.length]);
  for (let i = 0; i < pieces; i++) cuts.add(rand(text.length + 1));
  const points = [...cuts].sort((a, b) => a - b);
  return points.slice(1).map((end, i) => text.slice(points[i], end));
};

const collect = async (gen) => {
  const out = [];
  for await (const x of gen) out.push(x);
  return out;
};

// ---------------------------------------------------------------- JSON

const JSON_TEXTS = [
  '[1, {"a": "x"}, 3]',
  '{"name": "Alice", "tags": ["a", "b"], "n": 42}',
  '[1, 2] x',
  '{"a": 1} junk',
  '[[1e999, 2], 3',
  '  12 ',
  '["héllo 🌍", "世"]',
  '"\\ud83d\\ude00"',
  '{"deep": [[[[1]]]], "s": "unterminated',
];

// Per update: complete/consumed/value equal parsePartial of the prefix so far
// (minus the first half of a split surrogate pair, which is held back).
const runParser = (chunks) => {
  const p = new StreamParser();
  const committed = [];
  let prefix = '';
  for (const chunk of chunks) {
    const u = p.feed(chunk);
    prefix += chunk;
    const ref = parsePartial(prefix.replace(/[\ud800-\udbff]$/, ''));
    assert.equal(u.complete, ref.complete, JSON.stringify(chunks));
    assert.equal(u.consumed, ref.consumed, JSON.stringify(chunks));
    assert.deepEqual(u.value, ref.value, JSON.stringify(chunks));
    committed.push(...u.committed);
  }
  const end = p.close();
  committed.push(...end.committed);
  assert.deepEqual(p.close().committed, []); // idempotent
  return { committed, value: end.value };
};

// Duplicate keys are the one exception to split invariance: a member commits
// with the value it had when the next member began (as in Python), so only the
// per-update agreement with parsePartial is checked for it.
const DUPLICATE_KEYS = '{"a": 1, "b": 2, "a": 3}';
for (let cut = 0; cut <= DUPLICATE_KEYS.length; cut++) {
  runParser([DUPLICATE_KEYS.slice(0, cut), DUPLICATE_KEYS.slice(cut)]);
}

for (const text of JSON_TEXTS) {
  const whole = runParser([text]);
  assert.deepEqual(whole.value, parsePartial(text).value);
  for (let cut = 0; cut <= text.length; cut++) {
    assert.deepEqual(runParser([text.slice(0, cut), text.slice(cut)]), whole, `${text} @ ${cut}`);
  }
  assert.deepEqual(runParser([...text]), whole, `${text} char by char`);
  for (let i = 0; i < 20; i++) assert.deepEqual(runParser(randomSplit(text, 6)), whole, text);
}

// Regression: trailing garbage after a complete value never re-emits an item.
assert.deepEqual(await collect(streamJson(['[1, 2]', ' x'])), [1, 2]);

// Committed members are [key, value] pairs, like Object.entries.
assert.deepEqual(await collect(streamJson(['{"a": 1, "b"', ': [2]}'])), [
  ['a', 1],
  ['b', [2]],
]);

// A string chunk may split a surrogate pair; UTF-8 bytes may split anywhere.
{
  const text = '["héllo 🌍", "世"]';
  const expected = runParser([text]).committed;
  const at = text.indexOf('\udf0d');
  assert.deepEqual(await collect(streamJson([text.slice(0, at), text.slice(at)])), expected);
  const bytes = new TextEncoder().encode(text);
  for (let cut = 0; cut <= bytes.length; cut++) {
    assert.deepEqual(await collect(streamJson([bytes.slice(0, cut), bytes.slice(cut)])), expected, `byte ${cut}`);
  }
}

// The update's value is the snapshot at that update, even when read late.
{
  const p = new StreamParser();
  const first = p.feed('[1, {"a": "x');
  p.feed('yz"}, 3');
  p.close();
  assert.deepEqual(first.value, [1, { a: 'x' }]);
  assert.deepEqual(p.value, [1, { a: 'xyz' }, 3]);
  assert.ok(first instanceof StreamUpdate && Object.isFrozen(first));
  assert.deepEqual(JSON.parse(JSON.stringify(first)), {
    value: [1, { a: 'x' }],
    complete: false,
    consumed: 12,
    committed: [1],
  });
}

// Errors: closed streams, bad chunks, bad options.
{
  const p = new StreamParser();
  p.close();
  assert.throws(() => p.feed('1'), (e) => e.code === 'stream.closed');
  assert.throws(() => new StreamParser().feed(42), TypeError);
  assert.throws(() => new StreamParser().feed(new Uint8Array([0x22, 0xff])), TypeError); // invalid UTF-8
  const t = new StreamToolCalls();
  t.close();
  assert.throws(() => t.feed('x'), (e) => e.code === 'stream.closed');
}

// ---------------------------------------------------------------- tool calls

const TOOL_TEXTS = [
  ['search(query="rust (lang)", limit=5) then ping() and lookup(id=7)', false],
  [
    '<tool_call>{"name": "f", "arguments": {"x": 1}}</tool_call>\n<tool_call>{"name": "g", "arguments": {"y": [1, 2]}}</tool_call>',
    true,
  ],
  ['<invoke name="get"><parameter name="q">a > b</parameter></invoke>', true],
];

for (const [text, includeFormat] of TOOL_TEXTS) {
  const batch = parseToolCalls(text, { includeFormat });
  assert.ok(batch.length > 0);
  for (let i = 0; i < 40; i++) {
    const parts = randomSplit(text, rand(12));
    assert.deepEqual(await collect(streamToolCalls(parts, { includeFormat })), batch, JSON.stringify(parts));
  }
  assert.deepEqual(await collect(streamToolCalls([...text], { includeFormat })), batch);
}

{
  const det = new StreamToolCalls();
  assert.deepEqual(det.feed('ping('), []);
  assert.deepEqual(det.feed(')'), [{ name: 'ping', arguments: {} }]);
  assert.deepEqual(det.close(), []);
}

// ---------------------------------------------------------------- async sources and linear time

{
  async function* source(chunks) {
    for (const c of chunks) yield c;
  }
  const items = Array.from({ length: 7000 }, (_, i) => ({ id: i, name: `item ${i}`, tags: ['a', 'b'] }));
  const text = JSON.stringify(items);
  const chunks = [];
  for (let i = 0; i < text.length; i += 8) chunks.push(text.slice(i, i + 8));
  const start = performance.now();
  const got = await collect(streamJson(source(chunks)));
  const seconds = (performance.now() - start) / 1000;
  assert.ok(seconds < 5, `streamJson took ${seconds.toFixed(2)}s for ${text.length} chars`);
  assert.deepEqual(got, items);

  // A ReadableStream of UTF-8 bytes, as from fetch().body.
  const head = chunks.slice(0, 50);
  const stream = new ReadableStream({
    start(controller) {
      for (const c of head) controller.enqueue(new TextEncoder().encode(c));
      controller.close();
    },
  });
  const p = new StreamParser();
  const expected = [...p.feed(head.join('')).committed, ...p.close().committed];
  assert.deepEqual(await collect(streamJson(stream)), expected);
}

// ---------------------------------------------------------------- provider tool-call events

{
  const { ToolCallAccumulator } = beacon;
  const text = '{"q": "café 🌍", "n": [1, 2.5, null]}';
  const chat = (call) => ({ choices: [{ index: 0, delta: { tool_calls: [call] }, finish_reason: null }] });
  for (let cut = 0; cut <= text.length; cut++) {
    const high = text.charCodeAt(cut - 1);
    if (high >= 0xd800 && high <= 0xdbff) continue; // events carry whole strings
    const acc = new ToolCallAccumulator('openai');
    assert.deepEqual(acc.push(chat({ index: 0, id: 'c', function: { name: 'f', arguments: '' } })), []);
    for (const piece of [text.slice(0, cut), text.slice(cut)]) acc.push(chat({ index: 0, function: { arguments: piece } }));
    const partial = acc.partial();
    assert.equal(partial.length, 1);
    assert.equal(partial[0].complete, false);
    const done = acc.push({ choices: [{ index: 0, delta: {}, finish_reason: 'tool_calls' }] });
    assert.deepEqual(done, [{ id: 'c', name: 'f', arguments: JSON.parse(text), index: 0 }], `cut ${cut}`);
    assert.deepEqual(acc.finish(), []);
    assert.equal(acc.finished, true);
  }

  const acc = new ToolCallAccumulator('anthropic');
  assert.equal(acc.provider, 'anthropic');
  acc.push({ type: 'content_block_start', index: 0, content_block: { type: 'tool_use', id: 't', name: 'f', input: {} } });
  acc.push({ type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: '{"a": ' } });
  assert.throws(() => acc.push({ type: 'content_block_stop', index: 0 }), { code: 'tool_call.invalid_arguments' });
  assert.throws(() => acc.push('{}'), TypeError);
  assert.deepEqual(acc.finish(), []);
  assert.throws(() => acc.push({ type: 'ping' }), { code: 'stream.closed' });
  assert.throws(() => new ToolCallAccumulator('cohere'), { code: 'tool_call.invalid_provider' });

  const gemini = new ToolCallAccumulator('gemini');
  const got = gemini.push({
    candidates: [{ content: { parts: [{ functionCall: { name: 'get_weather', args: { city: 'Paris' } } }] } }],
  });
  assert.deepEqual(got, [{ id: null, name: 'get_weather', arguments: { city: 'Paris' }, index: 0 }]);
}

console.log('streaming: all assertions passed');
