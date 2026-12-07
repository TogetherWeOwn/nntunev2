'use strict';

const assert = require('node:assert/strict');
const { createRequire } = require('node:module');
const { resolve } = require('node:path');
const { test } = require('node:test');

const fromWeb = createRequire(resolve(__dirname, '../../../apps/web/package.json'));
const fromWrangler = createRequire(fromWeb.resolve('wrangler/package.json'));
const { Miniflare, Log, LogLevel, convertV4MiniflareOptions } = fromWrangler('miniflare');

const origin = 'https://playback.example.test';
const sha = 'a'.repeat(40);
const secret = Buffer.alloc(32, 1).toString('base64url');
const bundle = process.env.BROWSER_PLAYBACK_API_BUNDLE;

function runtime(path, bindings = {}, serviceBindings = {}) {
  const root = resolve(path);
  const options = convertV4MiniflareOptions({
    host: '127.0.0.1',
    compatibilityDate: '2026-10-01',
    log: new Log(LogLevel.NONE),
    modulesRoot: root,
    modules: [
      { type: 'ESModule', path: resolve(root, 'index.js') },
      { type: 'CompiledWasm', path: resolve(root, 'index_bg.wasm') },
    ],
    bindings: {
      RP_ORIGIN: origin,
      RP_ID: new URL(origin).hostname,
      BUILD_SHA: sha,
      HYPERDRIVE_CACHING_DISABLED: '1',
      VAULT_KEK_VERSION: '1',
      VAULT_KEK_BASE64: secret,
      SESSION_SECRET_BASE64: secret,
      ...bindings,
    },
    serviceBindings,
  });
  return new Miniflare({ ...options, telemetry: { enabled: false } });
}

test('playback routes retain the full API refusal and preflight behavior', async (t) => {
  const bindings = { ART_ENABLED: '1', ART_PUBLIC_ORIGIN: 'https://art.nntune.com' };
  const playback = runtime(bundle, bindings);
  t.after(() => playback.dispose());
  const full = runtime(resolve(__dirname, '../build'), bindings);
  t.after(() => full.dispose());

  const mbid = '11111111-1111-4111-8111-111111111111';
  for (const [method, path, status] of [
    ['GET', '/healthz', 200],
    ['GET', '/api/library', 401],
    ['GET', '/v1/library', 401],
    ['GET', '/v1/artists', 401],
    ['GET', '/v1/releases', 401],
    ['GET', `/v1/releases/${mbid}`, 401],
    ['GET', '/v1/tracks?limit=1', 401],
    ['GET', `/v1/tracks/${mbid}`, 401],
    ['GET', '/v1/art/placeholder', 200],
    ['GET', `/v1/releases/${mbid}/art`, 401],
    ['GET', '/v1/me/likes/session'],
    ['POST', '/v1/session/refresh'],
    ['PUT', '/v1/me/private-session'],
    ['POST', '/v1/plays'],
    ['POST', '/v1/plays/heartbeat'],
    ['POST', '/v1/plays/player/end'],
    ['GET', '/v1/plays/media/track/tab/player'],
    ['OPTIONS', '/v1/plays', 204],
    ['OPTIONS', '/v1/releases', 204],
    ['POST', '/internal/v1/private-playback/lease', 404],
    ['POST', '/internal/v1/private-playback/resolve', 404],
  ]) {
    const request = { method, headers: { origin }, signal: AbortSignal.timeout(10_000) };
    const [expected, actual] = await Promise.all([
      full.dispatchFetch(origin + path, request),
      playback.dispatchFetch(origin + path, request),
    ]);
    if (status !== undefined) assert.equal(expected.status, status, `full API: ${method} ${path}`);
    assert.equal(actual.status, expected.status, `${method} ${path}`);
    assert.equal(actual.headers.get('access-control-allow-origin'), expected.headers.get('access-control-allow-origin'));
    if (method === 'OPTIONS') {
      for (const header of ['access-control-allow-methods', 'access-control-allow-headers']) {
        assert.ok(expected.headers.has(header), header);
        assert.equal(actual.headers.get(header), expected.headers.get(header), header);
      }
    }
    if (path === '/healthz') assert.deepEqual(await actual.json(), { ok: true, build_sha: sha });
  }
});

test('the general API receives the original request and its response passes through', async (t) => {
  const cookies = ['one=fixture; Path=/', 'two=fixture; Path=/'];
  const calls = [];
  const playback = runtime(bundle, {}, {
    API_GENERAL: async (req) => {
      calls.push([req.method, req.url, req.headers.get('stripe-signature'), await req.text()]);
      return new Response('forwarded', {
        status: 201,
        headers: cookies.map((cookie) => ['set-cookie', cookie]),
      });
    },
  });
  t.after(() => playback.dispose());

  const url = `${origin}/v1/billing/webhook?probe=a%2Bb`;
  const response = await playback.dispatchFetch(url, {
    method: 'POST',
    body: 'signed fixture\n',
    headers: { 'stripe-signature': 'synthetic-signature' },
  });
  assert.deepEqual(calls, [['POST', url, 'synthetic-signature', 'signed fixture\n']]);
  assert.equal(response.status, 201);
  assert.deepEqual(response.headers.getSetCookie(), cookies);
  assert.equal(await response.text(), 'forwarded');
});

test('trial requests go to the full worker and a missing binding fails closed', async (t) => {
  const trial = runtime(bundle, { PRIVATE_TRIAL_UPLOAD_ENABLED: 'true' }, {
    API_GENERAL: () => new Response(null, { status: 204 }),
  });
  t.after(() => trial.dispose());
  assert.equal((await trial.dispatchFetch(origin + '/v1/plays', { method: 'POST' })).status, 204);

  const missing = runtime(bundle);
  t.after(() => missing.dispose());
  const url = origin + '/v1/admin/ingest';
  const response = await missing.dispatchFetch(url, { headers: { origin } });
  assert.equal(response.status, 503);
  assert.equal(response.headers.get('access-control-allow-origin'), origin);
  assert.equal(response.headers.get('access-control-allow-credentials'), 'true');
  assert.equal((await response.json()).code, 'service_unavailable');

  const refused = await missing.dispatchFetch(url, { headers: { origin: 'https://other.example.test' } });
  assert.equal(refused.status, 503);
  assert.equal(refused.headers.get('access-control-allow-origin'), null);
});

test('an active production smoke window or a scoped health check uses the full worker', async (t) => {
  const productionOrigin = 'https://nntune.com';
  const url = productionOrigin + '/healthz';
  const smokeRuntime = (deadline) => runtime(bundle, {
    RP_ORIGIN: productionOrigin,
    RP_ID: new URL(productionOrigin).hostname,
    ENVIRONMENT: 'production',
    PRIVATE_PRODUCTION_SMOKE_EXPIRES_AT: deadline,
  }, {
    API_GENERAL: () => new Response(null, { status: 204 }),
  });
  const expired = smokeRuntime('1');
  t.after(() => expired.dispose());
  assert.equal((await expired.dispatchFetch(url)).status, 200);
  assert.equal((await expired.dispatchFetch(url, {
    headers: { 'x-nntune-smoke-scope': 'fixture' },
  })).status, 204);

  const active = smokeRuntime(String(Math.floor(Date.now() / 1000) + 1_200));
  t.after(() => active.dispose());
  assert.equal((await active.dispatchFetch(url)).status, 204);
});
