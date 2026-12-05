'use strict';

const assert = require('node:assert/strict');
const { createRequire } = require('node:module');
const { resolve } = require('node:path');
const { test } = require('node:test');

const fromWeb = createRequire(resolve(__dirname, '../../apps/web/package.json'));
const fromWrangler = createRequire(fromWeb.resolve('wrangler/package.json'));
const { Miniflare, Log, LogLevel, convertV4MiniflareOptions } = fromWrangler('miniflare');

const origin = 'https://worker.example.test';

function releaseRuntime(worker, bindings = {}) {
  const root = resolve(__dirname, '../../workers', worker, 'build');
  const options = convertV4MiniflareOptions({
    host: '127.0.0.1',
    compatibilityDate: '2026-10-01',
    log: new Log(LogLevel.NONE),
    modulesRoot: root,
    modules: [
      { type: 'ESModule', path: resolve(root, 'index.js') },
      { type: 'CompiledWasm', path: resolve(root, 'index_bg.wasm') },
    ],
    bindings,
  });
  return new Miniflare({ ...options, telemetry: { enabled: false } });
}

for (const [worker, method, path, status, code] of [
  ['ingest', 'POST', '/v1/ingest/nzb', 503, 'service_unavailable'],
  ['mb', 'GET', '/v1/mb/release/invalid', 400, 'invalid_request'],
]) {
  test(`${worker} release bundle serves health and rejects an invalid request`, async (t) => {
    const runtime = releaseRuntime(worker);
    t.after(() => runtime.dispose());

    const health = await runtime.dispatchFetch(origin + '/healthz', { signal: AbortSignal.timeout(10_000) });
    assert.equal(health.status, 200);
    assert.equal(health.headers.get('cache-control'), 'no-store');
    assert.deepEqual(await health.json(), { ok: true });

    const refused = await runtime.dispatchFetch(origin + path, { method, signal: AbortSignal.timeout(10_000) });
    assert.equal(refused.status, status);
    assert.equal((await refused.json()).code, code);
  });
}

test('ordinary MB release refuses the retired snapshot backend', async (t) => {
  const runtime = releaseRuntime('mb', { MB_BACKEND: 'r2snapshot' });
  t.after(() => runtime.dispose());
  // The retired backend serves health before checking its benchmark token.
  const response = await runtime.dispatchFetch(origin + '/healthz', {
    signal: AbortSignal.timeout(10_000),
  });
  assert.equal(response.status, 404);
  assert.equal((await response.json()).code, 'not_found');
});
