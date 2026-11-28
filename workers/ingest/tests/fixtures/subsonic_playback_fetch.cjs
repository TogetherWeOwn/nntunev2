'use strict';

const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { createRequire } = require('node:module');
const { join, resolve } = require('node:path');
const { test } = require('node:test');

test('the release Worker gates and relays admitted Subsonic FLAC requests', { timeout: 60_000 }, async t => {
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  assert.equal(process.env.RUNNER_ENVIRONMENT, 'github-hosted');
  const root = resolve(__dirname, '../../../..');
  const fromWeb = createRequire(join(root, 'apps/web/package.json'));
  const fromWrangler = createRequire(fromWeb.resolve('wrangler/package.json'));
  const { Miniflare, Log, LogLevel, convertV4MiniflareOptions } = fromWrangler('miniflare');
  const bundle = join(root, 'workers/api/build');
  const { track, key, grantKey, custodyKey, cohort } = JSON.parse(
    readFileSync(join(process.env.RUNNER_TEMP, 'subsonic-playback.json'), 'utf8'),
  );
  const tone = readFileSync(join(root, 'fixtures/synthetic-flac/private-staging/tone-a.flac'));
  const listening = JSON.parse(cohort);
  const origin = 'https://catalogue.example.invalid';
  const base64 = byte => Buffer.alloc(32, byte).toString('base64url');
  const probes = [];
  let upstreamStatus;
  let streamCalls = 0;
  const contentRange = 'bytes 12-23/' + tone.length;

  const stream = request => {
    streamCalls++;
    assert.equal(request.url, `https://nntune-stream/play/${track}`);
    const auth = request.headers.get('authorization') ?? '';
    assert.ok(/^Bearer v4\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/.test(auth), 'service bearer required');
    const [user, boundTrack, play] = Buffer.from(auth.split('.')[1], 'base64url').toString().split('|');
    assert.equal(user, 'catalogue-other');
    assert.equal(boundTrack, track);
    const range = request.headers.get('range');
    probes.push({ range, play });
    if (upstreamStatus === 302) {
      return new Response(null, { status: 302, headers: { location: 'https://nntune-stream/other' } });
    }
    if (upstreamStatus === 404) return new Response(null, { status: 404 });
    const headers = {
      'content-type': 'audio/flac', 'accept-ranges': 'bytes', 'content-disposition': 'attachment',
      'set-cookie': 'fixture-cookie=discard', 'x-fixture-private': 'discard',
    };
    if (range) headers['content-range'] = contentRange;
    return new Response(range ? tone.subarray(12, 24) : tone, { status: range ? 206 : 200, headers });
  };

  const env = {
    HYPERDRIVE_CACHING_DISABLED: '1',
    RP_ID: new URL(origin).hostname, RP_ORIGIN: origin, SESSION_SECRET_BASE64: base64(24),
    VAULT_KEK_BASE64: base64(31), VAULT_KEK_VERSION: '1',
    SUBSONIC_INDEX_PEPPER: JSON.stringify({ current_version: 1, keys: { 1: base64(44) } }),
    SUBSONIC_REST_ENABLED: '1', PRIVATE_LISTENING_COHORT: cohort, PLAY_GRANT_SECRET: grantKey,
    PRIVATE_PLAYBACK_ENABLED: 'true', PRIVATE_PLAYBACK_ENVIRONMENT: listening.library_scope.environment_id,
    PRIVATE_PLAYBACK_LIBRARY: listening.library_scope.library_id,
    PRIVATE_PLAYBACK_S3_CONFIGURATION: '07070707-0707-4007-8007-070707070707',
    PRIVATE_PLAYBACK_S3_BUCKET: 'fixture-bucket',
    PRIVATE_PLAYBACK_ROOT_VERSION: '00000000-0000-4000-8000-000000000000',
    PRIVATE_PLAYBACK_ROOT_KEY: '11'.repeat(32), PRIVATE_PLAYBACK_CUSTODY_SECRET: custodyKey,
  };
  const options = (bindings, serviceBindings) => ({ ...convertV4MiniflareOptions({
    host: '127.0.0.1', cf: false, log: new Log(LogLevel.NONE),
    compatibilityDate: '2026-10-01', compatibilityFlags: ['enable_request_signal'],
    modulesRoot: bundle,
    modules: [
      { type: 'ESModule', path: join(bundle, 'worker/shim.mjs') },
      { type: 'ESModule', path: join(bundle, 'index.js') },
      { type: 'CompiledWasm', path: join(bundle, 'index_bg.wasm') },
    ],
    bindings, serviceBindings,
    hyperdrives: { HYPERDRIVE: 'postgresql://postgres:ci-throwaway@127.0.0.1:5432/nntune_ci?sslmode=disable' },
    outboundService: () => new Response(null, { status: 503 }),
  }), telemetry: { enabled: false } });
  const denied = JSON.stringify({ ...listening, invite_ids: [] });
  const runtime = new Miniflare(options({ ...env, PRIVATE_LISTENING_COHORT: denied }, { STREAM: stream }));
  t.after(() => runtime.dispose());
  const fetch = (range, id = track) => {
    const url = new URL('/rest/stream.view', origin);
    url.search = new URLSearchParams({ f: 'json', apiKey: key, id });
    return runtime.dispatchFetch(url.href, {
      headers: range ? { range } : undefined, signal: AbortSignal.timeout(20_000),
    });
  };
  const errorCode = async request => (await (await request).json())['subsonic-response']?.error?.code;
  assert.equal(await errorCode(fetch()), 50);
  await runtime.setOptions(options(env, {}));
  assert.equal(await errorCode(fetch()), 70);
  await runtime.setOptions(options(env, { STREAM: stream }));
  assert.equal(await errorCode(fetch(undefined, 'ffffffff-ffff-4fff-8fff-ffffffffffff')), 70);
  assert.equal(probes.length, 0);

  const full = await fetch();
  assert.equal(full.status, 200);
  assert.deepEqual(Buffer.from(await full.arrayBuffer()), tone);
  const partial = await fetch('bytes=12-23');
  assert.equal(partial.status, 206);
  assert.equal(partial.headers.get('content-range'), contentRange);
  assert.equal(partial.headers.get('content-type'), 'audio/flac');
  assert.equal(partial.headers.get('cache-control'), 'private, no-store');
  for (const discarded of ['content-disposition', 'set-cookie', 'x-fixture-private']) {
    assert.equal(partial.headers.get(discarded), null, discarded);
  }
  assert.deepEqual(Buffer.from(await partial.arrayBuffer()), tone.subarray(12, 24));
  assert.deepEqual(probes.map(({ range }) => range), [null, 'bytes=12-23']);
  assert.equal(probes[1].play, probes[0].play);
  const restart = await fetch();
  assert.equal(restart.status, 200);
  await restart.arrayBuffer();
  assert.notEqual(probes[2].play, probes[1].play);

  upstreamStatus = 404;
  assert.equal(await errorCode(fetch('bytes=12-23')), 70);
  upstreamStatus = 302;
  const beforeRedirect = streamCalls;
  const blocked = await fetch('bytes=12-23');
  assert.equal(blocked.status, 500);
  assert.equal(blocked.headers.get('location'), null);
  assert.equal(streamCalls, beforeRedirect + 1);
});
