import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import vm from 'node:vm';

const MODULE_URL = new URL('../evaluate-health-window.mjs', import.meta.url);
const CANARIES = [
  'SYNTHETIC_SECRET_NEVER_EMIT_914',
  'synthetic-person-914@example.invalid',
  'synthetic-tenant-914',
  'SYNTHETIC_COOKIE_NEVER_EMIT_914',
  'SYNTHETIC_STACK_NEVER_EMIT_914',
];
const FORBIDDEN = [];
const deny = (name) => (..._args) => {
  FORBIDDEN.push(name);
  throw new Error(`evaluator attempted forbidden ambient access: ${name}`);
};
const math = Object.create(Math);
math.random = deny('Math.random');
const context = vm.createContext({
  console: Object.fromEntries(['log', 'info', 'warn', 'error', 'debug', 'trace', 'dir', 'assert']
    .map((name) => [name, deny(`console.${name}`)])),
  fetch: deny('fetch'),
  WebSocket: deny('WebSocket'),
  XMLHttpRequest: deny('XMLHttpRequest'),
  Date: deny('Date'),
  JSON,
  performance: new Proxy({}, { get: deny('performance') }),
  process: new Proxy({}, { get: deny('process/environment') }),
  crypto: new Proxy({}, { get: deny('crypto/random') }),
  Math: math,
  setTimeout: deny('setTimeout'), setInterval: deny('setInterval'),
  setImmediate: deny('setImmediate'), queueMicrotask: deny('queueMicrotask'),
  TextEncoder, TextDecoder,
});
let namespace;
let loadFailure;
let lastRawResult;
try {
  const source = await readFile(MODULE_URL, 'utf8');
  const module = new vm.SourceTextModule(source, {
    context,
    identifier: MODULE_URL.href,
    importModuleDynamically: deny('dynamic import'),
  });
  await module.link(deny('static import'));
  await module.evaluate({ timeout: 1000 });
  namespace = module.namespace;
} catch (error) {
  loadFailure = error.code === 'ENOENT' ? 'missing health-window module' : 'evaluator did not load safely';
}

function evaluate(samples, ...policies) {
  const policy = policies.length === 0 ? policyFixture() : policies[0];
  assert.equal(typeof namespace?.evaluateHealthWindow, 'function', loadFailure ?? 'missing named export');
  const before = FORBIDDEN.length;
  let result;
  let thrown;
  try { result = namespace.evaluateHealthWindow(samples, policy); } catch (error) { thrown = error; }
  if (thrown) assertNoCanaries(String(thrown) + String(thrown?.stack));
  assert.equal(FORBIDDEN.length, before, 'evaluation attempted a forbidden side effect');
  assert.equal(thrown, undefined, 'JSON-compatible input must not throw');
  assert.notEqual(result, undefined, 'evaluation must return a verdict or null');
  assert.equal(typeof result?.then, 'undefined', 'evaluation must be synchronous');
  assertNoCanaries(JSON.stringify(result));
  lastRawResult = result;
  // Normalize only the cross-realm prototypes, not the production field values.
  return result === null ? null : JSON.parse(JSON.stringify(result));
}

function assertNoCanaries(text) {
  for (const canary of CANARIES) {
    assert.equal(text.includes(canary), false, 'evaluator leaked a synthetic secret/PII canary');
  }
}

function policyFixture(overrides = {}) {
  return {
    service: 'api', environment: 'staging', red_for_ms: 120000, min_samples: 2,
    ...overrides,
  };
}

function flipPolicy(field, first, second) {
  const policy = policyFixture();
  let reads = 0;
  Object.defineProperty(policy, field, {
    enumerable: true,
    get() {
      reads += 1;
      return reads === 1 ? first : second;
    },
  });
  return policy;
}

function sample(t, ok, overrides = {}) {
  return { t, ok, ...overrides };
}

function healthy(t, overrides = {}) {
  return sample(t, true, overrides);
}

function red(t, overrides = {}) {
  return sample(t, false, overrides);
}

function expectedOk(overrides = {}) {
  return {
    schema_version: 1, service: 'api', environment: 'staging',
    verdict: 'ok', reason: 'healthy',
    counts: { valid: 2, red: 0, malformed: 0 },
    longest_red_span_ms: 0, red_for_ms: 120000,
    ...overrides,
  };
}

function expectedBreach(overrides = {}) {
  return {
    schema_version: 1, service: 'api', environment: 'staging',
    verdict: 'breach', reason: 'breach',
    counts: { valid: 2, red: 2, malformed: 0 },
    longest_red_span_ms: 120000, red_for_ms: 120000,
    ...overrides,
  };
}

function expectedUnknown(overrides = {}) {
  return {
    schema_version: 1, service: 'api', environment: 'staging',
    verdict: 'unknown', reason: 'insufficient_data',
    counts: { valid: 0, red: 0, malformed: 0 },
    longest_red_span_ms: 0, red_for_ms: 120000,
    ...overrides,
  };
}

function deepFreeze(value) {
  if (value && typeof value === 'object') {
    for (const child of Object.values(value)) deepFreeze(child);
    Object.freeze(value);
  }
  return value;
}

test('all-healthy window is one exact-schema ok verdict at the floor', () => {
  const got = evaluate([healthy(0), healthy(60000)]);
  const want = expectedOk();
  assert.deepEqual(got, want);
  assert.equal(JSON.stringify(got), JSON.stringify(want));
});

test('one healthy sample inside a red span breaks the run', () => {
  const got = evaluate([red(0), healthy(1), red(120000)]);
  assert.equal(got.verdict, 'ok');
  assert.equal(got.longest_red_span_ms, 0);
});

test('longest span is the maximum run, not the first', () => {
  const got = evaluate([red(0), red(50000), healthy(60000), red(100000), red(200000)]);
  assert.equal(got.verdict, 'ok');
  assert.equal(got.longest_red_span_ms, 100000);
  assert.deepEqual(got.counts, { valid: 5, red: 4, malformed: 0 });
});

test('span exactly equal to red_for_ms breaches', () => {
  const got = evaluate([red(0), red(120000)]);
  assert.deepEqual(got, expectedBreach());
});

test('span one millisecond below red_for_ms stays ok', () => {
  const got = evaluate([red(0), red(119999)]);
  assert.equal(got.verdict, 'ok');
  assert.equal(got.reason, 'healthy');
  assert.equal(got.longest_red_span_ms, 119999);
});

test('single red sample never breaches at the floor', () => {
  const got = evaluate([red(0)], policyFixture({ red_for_ms: 1, min_samples: 1 }));
  assert.equal(got.verdict, 'ok');
  assert.equal(got.reason, 'healthy');
  assert.deepEqual(got.counts, { valid: 1, red: 1, malformed: 0 });
  assert.equal(got.longest_red_span_ms, 0);
});

test('empty window is unknown, never ok or breach', () => {
  const got = evaluate([]);
  assert.deepEqual(got, expectedUnknown());
});

test('below-floor reds with malformed entries stay unknown', () => {
  const samples = [red(0), red(120000), null, null, null, null, null];
  const got = evaluate(samples, policyFixture({ min_samples: 3 }));
  assert.equal(got.verdict, 'unknown');
  assert.equal(got.reason, 'insufficient_data');
  assert.deepEqual(got.counts, { valid: 2, red: 2, malformed: 5 });
  assert.equal(got.longest_red_span_ms, 120000);
  assert.equal(got.red_for_ms, 120000);
});

test('malformed entries carrying secrets are never echoed or scored', () => {
  const entry = {
    t: CANARIES[0], ok: CANARIES[1], secret: CANARIES[0], tenant_id: CANARIES[2],
  };
  const got = evaluate([healthy(0), healthy(60000), entry]);
  assert.deepEqual(got.counts, { valid: 2, red: 0, malformed: 1 });
  assert.equal(got.verdict, 'ok');
});

test('malformed entry between reds breaks the run', () => {
  const malformed = { t: 60000, ok: 'yes' };
  const got = evaluate([red(0), malformed, red(120000)]);
  assert.equal(got.verdict, 'ok');
  assert.equal(got.reason, 'healthy');
  assert.deepEqual(got.counts, { valid: 2, red: 2, malformed: 1 });
  assert.equal(got.longest_red_span_ms, 0);
});

test('leading malformed entry does not suppress a clean breach', () => {
  const got = evaluate([null, red(0), red(120000)]);
  assert.equal(got.verdict, 'breach');
  assert.equal(got.longest_red_span_ms, 120000);
  assert.deepEqual(got.counts, { valid: 2, red: 2, malformed: 1 });
});

test('unsorted healthy between reds stays ok only in t order', () => {
  const got = evaluate([red(0), red(120000), healthy(60000)]);
  assert.equal(got.verdict, 'ok');
  assert.equal(got.longest_red_span_ms, 0);
});

test('reverse-sorted sustained reds still breach', () => {
  const got = evaluate([red(120000), red(60000), red(0)]);
  assert.equal(got.verdict, 'breach');
  assert.equal(got.longest_red_span_ms, 120000);
});

test('stable order keeps a same-t healthy break after its red', () => {
  const got = evaluate([red(0), healthy(0), red(120000)]);
  assert.equal(got.verdict, 'ok');
  assert.equal(got.longest_red_span_ms, 0);
});

const invalidPolicies = [
  undefined, null, [], 'staging', 42, true,
  {},
  ...['service', 'environment', 'red_for_ms', 'min_samples']
    .map((key) => { const policy = policyFixture(); delete policy[key]; return policy; }),
  policyFixture({ service: 'web' }), policyFixture({ service: 'API' }),
  policyFixture({ service: 'api-staging' }), policyFixture({ service: '' }),
  policyFixture({ service: 'api ' }), policyFixture({ environment: 'production' }),
  policyFixture({ environment: 'Staging' }), policyFixture({ environment: 'staging-v2' }),
  policyFixture({ environment: '' }), policyFixture({ environment: 'staging ' }),
  policyFixture({ red_for_ms: 0 }), policyFixture({ red_for_ms: 3600001 }),
  policyFixture({ red_for_ms: -1 }), policyFixture({ red_for_ms: 2.5 }),
  policyFixture({ red_for_ms: '120000' }), policyFixture({ red_for_ms: null }),
  policyFixture({ red_for_ms: NaN }), policyFixture({ red_for_ms: Infinity }),
  policyFixture({ min_samples: 0 }), policyFixture({ min_samples: 100001 }),
  policyFixture({ min_samples: -1 }), policyFixture({ min_samples: 2.5 }),
  policyFixture({ min_samples: '2' }), policyFixture({ min_samples: null }),
  policyFixture({ min_samples: NaN }), policyFixture({ min_samples: Infinity }),
  policyFixture({ service: CANARIES[0] }),
];

test('policy caps at the exact finite limits remain valid', () => {
  const tiny = evaluate([red(0), red(1)],
    policyFixture({ red_for_ms: 1, min_samples: 1 }));
  assert.equal(tiny.verdict, 'breach');
  assert.equal(tiny.longest_red_span_ms, 1);
  const huge = evaluate([red(0), red(3600000)],
    policyFixture({ red_for_ms: 3600000, min_samples: 1 }));
  assert.equal(huge.verdict, 'breach');
  assert.equal(huge.longest_red_span_ms, 3600000);
  const floor = evaluate([healthy(0)], policyFixture({ min_samples: 1 }));
  assert.equal(floor.verdict, 'ok');
  const ceiling = evaluate([healthy(0), healthy(60000)],
    policyFixture({ min_samples: 100000 }));
  assert.equal(ceiling.verdict, 'unknown');
});

test('hostile throwing proxies fail safe without throwing', () => {
  const proxy = new Proxy(healthy(120000), {
    get() { throw new Error('synthetic boom'); },
  });
  const got = evaluate([healthy(0), healthy(60000), proxy]);
  assert.deepEqual(got.counts, { valid: 2, red: 0, malformed: 1 });
  const policyProxy = new Proxy(policyFixture(), {
    get() { throw new Error('synthetic boom'); },
  });
  assert.equal(evaluate([healthy(0), healthy(60000)], policyProxy), null);
});
