// Node ESM smoke test: load the wasm package and exercise each block.
import assert from 'node:assert/strict';
import * as beacon from '../pkg/index.mjs';

await beacon.init();

// extract / repair / partial
assert.deepEqual(beacon.extractJson('here: {"intent": "cancel"} done'), { intent: 'cancel' });
assert.deepEqual(beacon.repairJson('{"a": 1, "b": 2,}').value, { a: 1, b: 2 });
assert.equal(beacon.repairJson('{"a": 1, "b": 2,}').repairs[0].kind, 'trailing_comma');
const partial = beacon.parsePartial('{"intent": "canc');
assert.deepEqual(partial.value, { intent: 'canc' });
assert.equal(partial.complete, false);

// tool calls
assert.deepEqual(beacon.parseToolCall('search(query="rust", limit=5)'), {
  name: 'search',
  arguments: { query: 'rust', limit: 5 },
});

// schema
assert.equal(beacon.schemaErrors({ n: 'x' }, { type: 'object', properties: { n: { type: 'integer' } } }).length, 1);
beacon.validateSchema({ n: 1 }, { type: 'object', properties: { n: { type: 'integer' } } });

// x-* annotations, nullable, dialect="2020-12", assertFormats
{
  assert.deepEqual(beacon.schemaErrors(1, { type: 'integer', 'x-foo': { any: 1 } }), []);
  assert.throws(() => beacon.schemaErrors(null, { type: 'string', nullable: true }), (e) => e.code === 'schema.nullable');
  assert.throws(() => beacon.schemaErrors(1, { foo: 1 }), (e) => e.code === 'schema.invalid');
  const d = { dialect: '2020-12' };
  assert.deepEqual(beacon.schemaErrors(1, { foo: 1 }, d), []);
  assert.deepEqual(beacon.schemaErrors('ab', { pattern: '^(?=a)\\w+$' }, d), []);
  const slow = () => beacon.schemaErrors('a'.repeat(30) + '!', { pattern: '^(a+)+$' }, d);
  for (let i = 0; i < 3; i++) assert.throws(slow, (e) => e.code === 'schema.pattern_limit');
  assert.equal(beacon.schemaErrors('2026-13-01', { format: 'date' }, { ...d, assertFormats: true }).length, 1);
  assert.deepEqual(beacon.schemaErrors('2026-13-01', { format: 'date' }, d), []);
  // Non-ASCII text is invalid, never a wasm trap (used to slice mid-character).
  for (const fmt of ['date', 'time', 'date-time', 'email', 'ipv4', 'ipv6', 'uuid', 'uri']) {
    assert.equal(beacon.schemaErrors('12:34:5é', { format: fmt }, { ...d, assertFormats: true }).length, 1, fmt);
  }
  // Forward work in lookaheads is counted too (no backtracking involved).
  assert.throws(
    () => beacon.schemaErrors('a'.repeat(80000), { pattern: 'a(?=[^!]*$)b' }, d),
    (e) => e.code === 'schema.pattern_limit',
  );
  const compiled = new beacon.Schema({ prefixItems: [{ type: 'integer' }], unevaluatedItems: false }, d);
  assert.equal(compiled.dialect, '2020-12');
  assert.deepEqual(beacon.schemaErrors([1, 2], compiled).map((e) => e.keyword), ['unevaluatedItems']);
  assert.throws(() => beacon.schemaErrors([1], compiled, { assertFormats: true }));
  assert.throws(() => beacon.schemaErrors(1, {}, { dialect: 'draft-07' }), (e) => e.code === 'schema.invalid_dialect');
  assert.throws(() => new beacon.Schema({}, { dialect: 'nope' }), (e) => e instanceof Error);
}

// compiled schema
{
  const cases = [
    [{ n: 'x' }, { type: 'object', properties: { n: { type: 'integer' } } }],
    [{ intent: 'explode', confidence: 2 }, { type: 'object', properties: { intent: { enum: ['a', 'b'] }, confidence: { type: 'number', maximum: 1 } }, required: ['intent'] }],
    ['abc', { type: 'string', pattern: '^[0-9]+$' }],
  ];
  for (const [x, s] of cases) {
    assert.deepEqual(beacon.schemaErrors(x, new beacon.Schema(s)), beacon.schemaErrors(x, s));
  }
  const src = { type: 'object', properties: { a: { type: 'string' } } };
  const iso = new beacon.Schema(src);
  src.properties.a.type = 'integer';
  assert.equal(iso.schema.properties.a.type, 'string');
  assert.equal(beacon.schemaErrors({ a: 'x' }, iso).length, 0);
  assert.equal(beacon.schemaErrors({ a: 1 }, iso).length, 1);
  assert.throws(() => new beacon.Schema({ type: 3 }), (e) => e.code === 'schema.invalid');
  beacon.validateSchema({ n: 1 }, new beacon.Schema({ type: 'object' }));
  assert.throws(() => beacon.validateSchema('x', new beacon.Schema({ type: 'integer' })), (e) => e.name === 'SchemaValidationError');
}

// normalize / hash / cache
assert.equal(beacon.normalize('Hello   World\n\n'), 'Hello World');
assert.equal(beacon.hashContent({ a: 1, b: 2 }), beacon.hashContent({ b: 2, a: 1 }));
assert.equal(beacon.cacheKey(['sys', 'prompt']).length, 32); // length is hex-char count

// redact / pii
assert.equal(beacon.redact('Email me at alice@example.com'), 'Email me at [REDACTED:email]');
assert.equal(beacon.detectPii('alice@example.com')[0].label, 'email');

// template
assert.equal(beacon.template('Hi {name}', { name: 'Al' }), 'Hi Al');
assert.deepEqual(beacon.templateVariables('{b} and {a}'), ['b', 'a']);

// citations / injection
assert.equal(beacon.extractCitations('see [1] and [^a]')[0].ref, '1');
assert.deepEqual(beacon.detectInjection('1 OR 1=1').map((f) => f.label), ['sql_injection']);
assert.equal(beacon.scanArguments({ q: "x'; DROP TABLE t" })[0].path, '/q');

// retry
const d = beacon.retryClassify({ status: 429, attempt: 1 });
assert.equal(d.retry, true);
assert.equal(typeof beacon.retryBackoffMs({ attempt: 1 }), 'number');

// errors carry a code
try {
  beacon.extractJson('no json here at all', { required: true });
  throw new Error('expected a throw');
} catch (e) {
  assert.equal(typeof e.code, 'string');
  assert.ok(e.code.startsWith('json.'));
}

console.log('smoke: all assertions passed');
