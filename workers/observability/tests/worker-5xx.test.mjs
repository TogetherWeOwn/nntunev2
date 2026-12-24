import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import { Clock, Storage, START } from './runtime-harness.mjs';

const hooks = registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'cloudflare:workers') {
      return { shortCircuit: true, url: 'data:text/javascript,export class DurableObject {constructor(ctx,env){Object.assign(this,{ctx,env})}}' };
    }
    return next(specifier, context);
  },
});
const { default: worker, MusicCanary, Worker5xxBurst } = await import('../worker-5xx.mjs');
hooks.deregister();

const API = 'nntune-api';
const WEB = 'nntune-web';
const PROOF = 'ts-nntunev2-cx5xx';
const PRODUCTION_PROOF = 'ts-nntunev2-cx5xxprod';
const PRIVATE = 'fake-user-private-query';
const invocation = (scriptName, status) => ({
  scriptName, outcome: 'ok',
  event: { response: { status }, request: { url: `https://example.invalid/?key=${PRIVATE}` } },
});

function harness(t, mode, responseStatus = 200) {
  const clock = new Clock();
  const requests = [];
  const objects = new Map();
  const env = {
    ALERT_MODE: mode,
    LOGS_ACCOUNT_ID: 'a'.repeat(32),
    OPS_ALERT_WEBHOOK_URL: 'https://discord.com/api/webhooks/123/synthetic-test',
    BURSTS: {
      getByName(script) {
        if (!objects.has(script)) {
          const storage = new Storage(clock);
          objects.set(script, new Worker5xxBurst({ storage: storage.api() }, env));
        }
        return objects.get(script);
      },
    },
  };
  t.mock.method(Date, 'now', () => clock.now);
  t.mock.method(globalThis, 'fetch', async (url, init) => {
    assert.equal(url, `${env.OPS_ALERT_WEBHOOK_URL}?wait=true`);
    const payload = JSON.parse(init.body);
    assert.ok(!init.body.includes(PRIVATE));
    assert.deepEqual(payload.allowed_mentions, { parse: [] });
    requests.push(payload.content);
    return new Response(null, { status: responseStatus });
  });
  return {
    clock, requests, objects, env,
    async tail(...events) {
      const waits = [];
      worker.tail(events, env, { waitUntil: (promise) => waits.push(promise) });
      await Promise.all(waits);
    },
  };
}

test('playback canary validates the grant destination, measures body bytes and alerts by episode', async (t) => {
  const track = '0b4345a4-e257-44c9-82cc-b93bce5bfd4b';
  const key = 'ntk_' + 'A'.repeat(43);
  const streamUrl = 'https://stream.nntune.com/play/' + track;
  const env = {
    ALERT_MODE: 'production',
    MUSIC_CANARY_CONFIG: JSON.stringify({ key, track, accessId: 'staging-id', accessSecret: 'staging-value' }),
    OPS_ALERT_WEBHOOK_URL: 'https://discord.com/api/webhooks/123/synthetic-test',
  };
  const object = new MusicCanary({
    storage: new Storage(new Clock()).api(),
    blockConcurrencyWhile: (fn) => fn(),
  }, env);
  const alerts = [];
  let url = streamUrl;
  let ms = 800;
  let now = 0;
  let streamCalls = 0;
  t.mock.method(performance, 'now', () => now);
  t.mock.method(globalThis, 'fetch', async (target, options) => {
    if (target === `${env.OPS_ALERT_WEBHOOK_URL}?wait=true`) {
      alerts.push(JSON.parse(options.body));
      return new Response(null, { status: alerts.length === 2 ? 503 : 200 });
    }
    assert.equal(options.redirect, 'manual');
    if (target === streamUrl) {
      streamCalls += 1;
      assert.deepEqual(options.headers, { authorization: 'Bearer v4.synthetic', range: 'bytes=0-1023' });
      return new Response(new ReadableStream({
        pull(controller) {
          now += ms;
          controller.enqueue(new Uint8Array(1024));
          controller.close();
        },
      }), { status: 206, headers: { 'content-range': 'bytes 0-1023/2048' } });
    }
    assert.equal(options.headers.authorization, 'Bearer ' + key);
    if (target === 'https://nntune.com/v1/tracks?limit=1') return Response.json({ items: [{ mbid: track }] });
    assert.equal(target, 'https://nntune.com/v1/plays');
    return Response.json({ grant: 'v4.synthetic', stream_url: url });
  });
  const slot = (number) => START + 300_000 * number;
  for (let i = 0; i < 6; i++) assert.equal((await object.run(slot(i))).firstByteMs, 800);
  assert.equal(alerts.length, 0);
  ms = 801;
  assert.equal((await object.run(slot(6))).p95Ms, 801);
  assert.equal(await object.run(slot(6)), null);
  assert.match(alerts[0].content, /p95 801 ms/);
  url = 'https://outside.example/play/leak';
  for (let i = 7; i <= 10; i++) assert.equal((await object.run(slot(i))).failure, 'play');
  assert.equal(streamCalls, 7);
  assert.equal(alerts.length, 3);
  assert.match(alerts[1].content, /two consecutive failures/);
  assert.deepEqual(alerts[1], alerts[2]);
  await worker.scheduled({ cron: '*/5 * * * *', scheduledTime: slot(11) }, {});
});

test('only allowlisted integer HTTP 5xx statuses reach storage', async (t) => {
  const h = harness(t, 'production');
  await h.tail(invocation(API, 200), invocation(API, 499), invocation(API, 600),
    invocation(API, '500'), invocation(API, undefined), invocation(PROOF, 503),
    invocation('nntune-api-staging', 500), { scriptName: API, outcome: 'exception' });
  assert.equal(h.objects.size, 0);
  h.env.ALERT_MODE = undefined;
  await h.tail(invocation(API, 500));
  assert.equal(h.objects.size, 0);
  assert.equal(worker.fetch().status, 404);
});

test('the first 5xx pages immediately and reserves a per-Worker cooldown atomically', async (t) => {
  const h = harness(t, 'production');
  await h.tail(invocation(API, 599));
  assert.equal(h.requests.length, 1);
  assert.match(h.requests[0], /Production Worker 5xx on nntune-api/);
  await h.tail(invocation(WEB, 500), invocation(WEB, 503), invocation(WEB, 504));
  assert.equal(h.requests.length, 2);
  assert.match(h.requests[1], /nntune-web\/production\/observability\/logs/);
  h.clock.now += 299_999;
  await h.tail(invocation(API, 503));
  assert.equal(h.requests.length, 2);
  h.clock.now += 1;
  await Promise.all([h.tail(invocation(API, 500)), h.tail(invocation(API, 502))]);
  assert.equal(h.requests.length, 3);
  assert.equal(await h.objects.get(API).syntheticDelivery(), null);
});

test('synthetic receipt requires Discord acceptance', async (t) => {
  const h = harness(t, 'test');
  await h.tail(invocation(API, 500), invocation(PRODUCTION_PROOF, 503));
  assert.equal(h.objects.has(API), false);
  assert.equal(h.objects.has(PRODUCTION_PROOF), false);
  await h.tail(invocation(PROOF, 503));
  assert.equal(await h.objects.get(PROOF).syntheticDelivery(), START);
  assert.match(h.requests[0], /Synthetic \(staging proof\) Worker 5xx/);

  h.clock.now += 300_000;
  t.mock.method(globalThis, 'fetch', async () => new Response(null, { status: 503 }));
  await h.tail(invocation(PROOF, 503));
  assert.equal(await h.objects.get(PROOF).syntheticDelivery(), START);
});

test('production proof is labeled and does not reserve a real Worker cooldown', async (t) => {
  const h = harness(t, 'production');
  await h.tail(invocation(PRODUCTION_PROOF, 503));
  assert.equal(await h.objects.get(PRODUCTION_PROOF).syntheticDelivery(), START);
  assert.match(h.requests[0], /Synthetic \(production proof\) Worker 5xx/);
  assert.doesNotMatch(h.requests[0], /https:\/\//);
  await h.tail(invocation(API, 500));
  assert.match(h.requests[1], /Production Worker 5xx on nntune-api/);
});

test('failed Discord delivery does not issue a receipt or retry during cooldown', async (t) => {
  const h = harness(t, 'test', 503);
  await h.tail(invocation(PROOF, 503));
  await h.tail(invocation(PROOF, 503), invocation(PROOF, 503));
  assert.equal(h.requests.length, 1);
  assert.equal(await h.objects.get(PROOF).syntheticDelivery(), null);
});

test('tail waitUntil catches Durable Object observe failures without rejecting or leaking secrets', async (t) => {
  const cases = [
    {
      name: 'TypeError',
      reason: new TypeError('rpc failed for synthetic-webhook-secret-token'),
      expectedError: 'TypeError',
      forbidden: ['synthetic-webhook-secret-token', 'rpc failed'],
    },
    {
      name: 'synthetic string',
      reason: 'synthetic-raw-rejection-secret',
      expectedError: 'unknown',
      forbidden: ['synthetic-raw-rejection-secret'],
    },
    {
      name: 'custom Error name',
      reason: Object.assign(new Error('synthetic-custom-detail'), { name: 'SyntheticCustomErrorName' }),
      expectedError: 'unknown',
      forbidden: ['SyntheticCustomErrorName', 'synthetic-custom-detail'],
    },
    {
      name: 'plain object with throwing toString',
      reason: { name: 'TypeError', toString() { throw new Error('coerced'); } },
      expectedError: 'unknown',
      forbidden: ['coerced'],
    },
  ];
  for (const { name, reason, expectedError, forbidden } of cases) {
    const errors = [];
    const mock = t.mock.method(console, 'error', (line) => errors.push(String(line)));
    try {
      const env = {
        ALERT_MODE: 'production',
        BURSTS: {
          getByName() {
            return {
              observe: () => Promise.reject(reason),
            };
          },
        },
      };
      const waits = [];
      worker.tail([invocation(API, 500)], env, { waitUntil: (promise) => waits.push(promise) });
      assert.equal(waits.length, 1, name);
      await Promise.all(waits);
      assert.equal(errors.length, 1, name);
      assert.deepEqual(JSON.parse(errors[0]), {
        event: 'worker_5xx_observe_failed',
        script: API,
        error: expectedError,
      }, name);
      for (const secret of forbidden) {
        assert.ok(!errors[0].includes(secret), `${name} leaked ${secret}`);
      }
    } finally {
      mock.mock.restore();
    }
  }
});
