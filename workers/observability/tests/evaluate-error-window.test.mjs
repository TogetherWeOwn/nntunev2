import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import vm from 'node:vm';

const MODULE_URL = new URL('../evaluate-error-window.mjs', import.meta.url);
const SHA_A = '0123456789abcdef0123456789abcdef01234567';
const SHA_B = 'fedcba9876543210fedcba9876543210fedcba98';
const SHA_C = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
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
  throw new Error(`reducer attempted forbidden ambient access: ${name}`);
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
  loadFailure = error.code === 'ENOENT' ? 'missing reducer module' : 'reducer did not load safely';
}

function evaluate(observations, ...policies) {
  const policy = policies.length === 0 ? policyFixture() : policies[0];
  assert.equal(typeof namespace?.evaluateErrorWindow, 'function', loadFailure ?? 'missing named export');
  const before = FORBIDDEN.length;
  let result;
  let thrown;
  try { result = namespace.evaluateErrorWindow(observations, policy); } catch (error) { thrown = error; }
  if (thrown) assertNoCanaries(String(thrown) + String(thrown.stack));
  assert.equal(FORBIDDEN.length, before, 'reduction attempted a forbidden side effect');
  assert.equal(thrown, undefined, 'JSON-compatible input must not throw');
  assert.notEqual(result, undefined, 'reduction must return a verdict or null');
  assert.equal(typeof result?.then, 'undefined', 'reduction must be synchronous');
  assertNoCanaries(JSON.stringify(result));
  lastRawResult = result;
  // Normalize only the cross-realm prototypes, not the production field values.
  return result === null ? null : JSON.parse(JSON.stringify(result));
}

function assertNoCanaries(text) {
  for (const canary of CANARIES) {
    assert.equal(text.includes(canary), false, 'reducer leaked a synthetic secret/PII canary');
  }
}

function policyFixture(overrides = {}) {
  return {
    service: 'api', environment: 'staging', min_invocations: 4,
    max_error_rate: { failed: 1, total: 4 },
    per_error_class: {}, per_release: {},
    ...overrides,
  };
}

function obs(overrides = {}) {
  return {
    schema_version: 1, service: 'api', environment: 'staging', outcome: 'ok', http_status: 200,
    failure_flags: { http_5xx: false, exception: false, exceeded_cpu: false, exceeded_memory: false },
    build_sha: SHA_A, release: SHA_A, route: 'GET /v1/library/search', error_class: 'unknown',
    ...overrides,
  };
}

function failedObs(overrides = {}) {
  return obs({
    outcome: 'exception', http_status: 500,
    failure_flags: { http_5xx: true, exception: true, exceeded_cpu: false, exceeded_memory: false },
    error_class: 'internal_error',
    ...overrides,
  });
}

function bucket(key, total, failed, decimal) {
  return { key, total, failed, decimal };
}

function emptyOverflow() {
  return { total: 0, failed: 0, distinct_keys: 0 };
}

function expectedVerdict(overrides = {}) {
  return {
    schema_version: 1, service: 'api', environment: 'staging',
    verdict: 'pass', reason: 'ok',
    counts: {
      total: 4, failed: 1, healthy: 3, excluded: 0, malformed: 0,
      by_flag: { http_5xx: 1, exception: 1, exceeded_cpu: 0, exceeded_memory: 0 },
    },
    rate: { failed: 1, total: 4, decimal: '0.2500' },
    thresholds: { overall: { failed: 1, total: 4, breached: false }, breached_rules: [] },
    breakdowns: {
      by_error_class: {
        buckets: [bucket('internal_error', 1, 1, '1.0000'), bucket('unknown', 3, 0, '0.0000')],
        overflow: emptyOverflow(),
      },
      by_release: { buckets: [bucket(SHA_A, 4, 1, '0.2500')], overflow: emptyOverflow() },
      by_route: { buckets: [bucket('GET /v1/library/search', 4, 1, '0.2500')], overflow: emptyOverflow() },
    },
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

test('healthy majority is one exact-schema pass verdict at the floor', () => {
  const observations = [obs(), obs(), obs(), failedObs()];
  const want = expectedVerdict();
  const got = evaluate(observations);
  assert.deepEqual(got, want);
  assert.equal(JSON.stringify(got), JSON.stringify(want));
});

test('observed rate exactly at the threshold is a pass, not a breach', () => {
  const observations = [obs(), obs(), obs(), failedObs()];
  const got = evaluate(observations, policyFixture({ max_error_rate: { failed: 1, total: 4 } }));
  assert.equal(got.verdict, 'pass');
  assert.deepEqual(got.thresholds.breached_rules, []);
});

test('breach uses exact integer math even when decimals round equally', () => {
  const observations = [obs(), obs(), failedObs()];
  const got = evaluate(observations, policyFixture({
    min_invocations: 3, max_error_rate: { failed: 3333, total: 10000 },
  }));
  assert.equal(got.rate.decimal, '0.3333');
  assert.equal(got.thresholds.overall.breached, true);
  assert.deepEqual(got.thresholds.breached_rules, ['overall']);
  assert.equal(got.verdict, 'breach');
});

test('empty window is unknown with a zero rational, never 0% pass or breach', () => {
  const got = evaluate([]);
  assert.equal(got.verdict, 'unknown');
  assert.equal(got.reason, 'insufficient_data');
  assert.deepEqual(got.rate, { failed: 0, total: 0, decimal: '0.0000' });
  assert.deepEqual(got.thresholds.breached_rules, []);
  assert.equal(got.thresholds.overall.breached, false);
  assert.deepEqual(got.counts, {
    total: 0, failed: 0, healthy: 0, excluded: 0, malformed: 0,
    by_flag: { http_5xx: 0, exception: 0, exceeded_cpu: 0, exceeded_memory: 0 },
  });
});

test('below-floor window suppresses even an obvious breach', () => {
  const got = evaluate([failedObs(), failedObs(), failedObs()],
    policyFixture({ min_invocations: 4, max_error_rate: { failed: 0, total: 1 } }));
  assert.equal(got.verdict, 'unknown');
  assert.equal(got.reason, 'insufficient_data');
  assert.deepEqual(got.thresholds.breached_rules, []);
  assert.equal(got.thresholds.overall.breached, false);
  assert.deepEqual(got.rate, { failed: 3, total: 3, decimal: '1.0000' });
});

test('excluded observations never contribute to flags, rates or breakdowns', () => {
  const observations = [obs(), obs(), obs(), failedObs({ service: 'ingest' })];
  const got = evaluate(observations, policyFixture({ min_invocations: 3 }));
  assert.deepEqual(got.counts.by_flag, { http_5xx: 0, exception: 0, exceeded_cpu: 0, exceeded_memory: 0 });
  assert.deepEqual(got.rate, { failed: 0, total: 3, decimal: '0.0000' });
  assert.equal(got.breakdowns.by_error_class.buckets.some((entry) => entry.key === 'internal_error'), false);
});

test('flags decide failure even when outcome and status disagree', () => {
  const observations = [
    obs({ outcome: 'exception', http_status: 500 }),
    obs({ outcome: 'ok', http_status: 200 }),
    obs({ outcome: 'ok', http_status: 200 }),
    obs({ outcome: 'ok', http_status: 200, failure_flags: {
      http_5xx: false, exception: false, exceeded_cpu: false, exceeded_memory: true,
    } }),
  ];
  const got = evaluate(observations);
  assert.equal(got.counts.failed, 1);
  assert.deepEqual(got.counts.by_flag, { http_5xx: 0, exception: 0, exceeded_cpu: 0, exceeded_memory: 1 });
});

test('malformed entries carrying secrets are never echoed or scored', () => {
  const observations = [obs(), obs(), obs(), {
    schema_version: 1, service: CANARIES[0], environment: CANARIES[2],
    failure_flags: { http_5xx: true, exception: true, exceeded_cpu: true, exceeded_memory: true },
    release: CANARIES[0], route: CANARIES[1], error_class: CANARIES[0], secret: CANARIES[3],
  }];
  const got = evaluate(observations, policyFixture({ min_invocations: 3 }));
  assert.equal(got.counts.excluded, 1);
  assert.equal(got.counts.failed, 0);
  assert.deepEqual(got.counts.by_flag, { http_5xx: 0, exception: 0, exceeded_cpu: 0, exceeded_memory: 0 });
});

test('throwing getters fail safe as malformed without throwing', () => {
  const hostile = obs();
  Object.defineProperty(hostile, 'failure_flags', { enumerable: true, get() { throw new Error('hostile getter'); } });
  const got = evaluate([obs(), obs(), obs(), hostile]);
  assert.equal(got.counts.malformed, 1);
  assert.equal(got.counts.total, 3);
});

const invalidPolicies = [
  undefined, null, [], 'staging', {},
  ...['service', 'environment', 'min_invocations', 'max_error_rate', 'per_error_class', 'per_release']
    .map((key) => { const policy = policyFixture(); delete policy[key]; return policy; }),
  policyFixture({ service: 'observer' }), policyFixture({ environment: 'production' }),
  policyFixture({ service: 'api-staging' }), policyFixture({ environment: 'staging-v2' }),
  policyFixture({ service: 'API' }), policyFixture({ environment: 'STAGING' }),
  policyFixture({ service: 'api ' }), policyFixture({ environment: 'staging\n' }),
  policyFixture({ min_invocations: 0 }), policyFixture({ min_invocations: 1000001 }),
  policyFixture({ min_invocations: 2.5 }), policyFixture({ min_invocations: '4' }),
  policyFixture({ min_invocations: null }),
  policyFixture({ max_error_rate: null }), policyFixture({ max_error_rate: [] }),
  policyFixture({ max_error_rate: { failed: 1 } }), policyFixture({ max_error_rate: { total: 4 } }),
  policyFixture({ max_error_rate: { failed: -1, total: 4 } }),
  policyFixture({ max_error_rate: { failed: 2, total: 1 } }),
  policyFixture({ max_error_rate: { failed: 1, total: 0 } }),
  policyFixture({ max_error_rate: { failed: 1.5, total: 4 } }),
  policyFixture({ max_error_rate: { failed: '1', total: 4 } }),
  policyFixture({ per_error_class: [] }), policyFixture({ per_release: [] }),
  policyFixture({ per_error_class: { Bad_Name: { failed: 1, total: 4 } } }),
  policyFixture({ per_error_class: { ['a'.repeat(65)]: { failed: 1, total: 4 } } }),
  policyFixture({ per_error_class: { internal_error: { failed: 2, total: 1 } } }),
  policyFixture({ per_release: { NOTHEX: { failed: 1, total: 4 } } }),
  policyFixture({ per_release: { [SHA_A.slice(0, 39)]: { failed: 1, total: 4 } } }),
  policyFixture({ per_release: { [SHA_A]: { failed: 1, total: 0 } } }),
  policyFixture({ per_error_class: Object.fromEntries(
    Array.from({ length: 65 }, (_, i) => [`error_${i}`, { failed: 1, total: 4 }])) }),
  policyFixture({ per_release: Object.fromEntries(
    Array.from({ length: 65 }, (_, i) => [(i + 1).toString(16).padStart(40, '0'), { failed: 1, total: 4 }])) }),
  policyFixture({ service: CANARIES[0] }),
];

test('policy caps at the exact finite limits remain valid', () => {
  const policy = policyFixture({
    min_invocations: 1,
    per_error_class: Object.fromEntries(
      Array.from({ length: 64 }, (_, i) => [`error_${i}`, { failed: 1, total: 1 }])),
    per_release: Object.fromEntries(
      Array.from({ length: 64 }, (_, i) => [(i + 1).toString(16).padStart(40, '0'), { failed: 1, total: 1 }])),
  });
  const got = evaluate([obs()], policy);
  assert.equal(got.verdict, 'pass');
});

test('per-error-class breach names the key alongside the overall rule', () => {
  const observations = [obs(), obs(), obs(), failedObs()];
  const got = evaluate(observations, policyFixture({
    per_error_class: { internal_error: { failed: 0, total: 1 } },
  }));
  assert.equal(got.verdict, 'breach');
  assert.deepEqual(got.thresholds.breached_rules, ['error_class:internal_error']);
  assert.equal(got.thresholds.overall.breached, false);
});

test('per-release breach uses that release bucket totals only', () => {
  const observations = [
    obs({ release: SHA_A }), obs({ release: SHA_A }),
    failedObs({ release: SHA_B }), failedObs({ release: SHA_B }),
  ];
  const got = evaluate(observations, policyFixture({
    max_error_rate: { failed: 1, total: 1 },
    per_release: { [SHA_B]: { failed: 1, total: 4 } },
  }));
  assert.equal(got.verdict, 'breach');
  assert.deepEqual(got.thresholds.breached_rules, [`release:${SHA_B}`]);
});

test('per-key rules for absent keys never breach', () => {
  const observations = [obs(), obs(), obs(), obs()];
  const got = evaluate(observations, policyFixture({
    per_error_class: { internal_error: { failed: 0, total: 1 } },
    per_release: { [SHA_B]: { failed: 0, total: 1 } },
  }));
  assert.equal(got.verdict, 'pass');
  assert.deepEqual(got.thresholds.breached_rules, []);
});

test('multiple breached rules are all named in sorted order', () => {
  const observations = [failedObs({ release: SHA_B }), failedObs({ release: SHA_B }),
    failedObs({ release: SHA_B }), failedObs({ release: SHA_B })];
  const got = evaluate(observations, policyFixture({
    max_error_rate: { failed: 0, total: 1 },
    per_error_class: { internal_error: { failed: 0, total: 1 } },
    per_release: { [SHA_B]: { failed: 0, total: 1 } },
  }));
  assert.deepEqual(got.thresholds.breached_rules,
    ['error_class:internal_error', 'overall', `release:${SHA_B}`]);
});

test('invalid breakdown keys fold into unknown without losing totals', () => {
  const observations = [
    obs({ release: 'NOTHEX', error_class: 'Bad!', route: 'not a route' }),
    obs({ release: 42, error_class: null, route: 'GET /v1/ping%3Ft%3Dsynthetic' }),
    obs(),
    failedObs(),
  ];
  const got = evaluate(observations);
  assert.equal(got.counts.total, 4);
  assert.equal(got.counts.malformed, 0);
  assert.deepEqual(got.breakdowns.by_release.buckets,
    [bucket(SHA_A, 2, 1, '0.5000'), bucket('unknown', 2, 0, '0.0000')]);
  assert.deepEqual(got.breakdowns.by_error_class.buckets,
    [bucket('internal_error', 1, 1, '1.0000'), bucket('unknown', 3, 0, '0.0000')]);
  assert.deepEqual(got.breakdowns.by_route.buckets,
    [bucket('GET /v1/library/search', 2, 1, '0.5000'), bucket('unknown', 2, 0, '0.0000')]);
});

function distinctReleases(count) {
  return Array.from({ length: count }, (_, i) => {
    const release = (i + 1).toString(16).padStart(40, '0');
    return i % 2 === 0 ? obs({ release }) : failedObs({ release });
  });
}

test('release breakdown caps at 32 buckets with a summed overflow bucket', () => {
  const observations = distinctReleases(35);
  const got = evaluate(observations, policyFixture({ min_invocations: 1 }));
  const buckets = got.breakdowns.by_release.buckets;
  assert.equal(buckets.length, 32);
  assert.deepEqual(buckets, [...buckets].sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0)));
  assert.equal(buckets[0].key, '0000000000000000000000000000000000000001');
  const foldedKeys = [...new Set(observations.map((entry) => entry.release))].sort().slice(32);
  assert.equal(got.breakdowns.by_release.overflow.distinct_keys, 3);
  const folded = observations.filter((entry) => foldedKeys.includes(entry.release));
  assert.equal(got.breakdowns.by_release.overflow.total, folded.length);
  assert.equal(got.breakdowns.by_release.overflow.failed,
    folded.filter((entry) => entry.failure_flags.exception).length);
  const bucketedTotal = buckets.reduce((sum, entry) => sum + entry.total, 0);
  assert.equal(bucketedTotal + got.breakdowns.by_release.overflow.total, 35);
});

test('same multiset in a different order still serializes identically', () => {
  const policy = policyFixture({ min_invocations: 1 });
  const first = evaluate([failedObs({ release: SHA_B }), obs(), obs()], policy);
  const second = evaluate([obs(), obs(), failedObs({ release: SHA_B })], policy);
  assert.equal(JSON.stringify(second), JSON.stringify(first));
});

test('fresh output cannot mutate a later verdict, the input, or the policy', () => {
  const observations = [obs(), obs(), obs(), failedObs()];
  const policy = policyFixture();
  assert.deepEqual(evaluate(observations, policy), expectedVerdict());
  // Frozen output is also valid, hence Reflect.set rather than strict assignment.
  Reflect.set(lastRawResult, 'verdict', 'changed');
  Reflect.set(lastRawResult.counts, 'failed', 999);
  Reflect.set(lastRawResult.counts.by_flag, 'exception', true);
  Reflect.set(lastRawResult.rate, 'decimal', 'changed');
  assert.deepEqual(evaluate(observations, policy), expectedVerdict());
  assert.equal(observations.length, 4);
  assert.deepEqual(policy, policyFixture());
});
