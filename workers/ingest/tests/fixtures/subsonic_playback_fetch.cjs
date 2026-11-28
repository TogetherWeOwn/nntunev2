'use strict';

const assert = require('node:assert/strict');

module.exports = async options => {
  // WorkerGlobalScope returns a numeric handle. Keep the Node Timeout object
  // intact behind that handle so a dropped Rust Delay can cancel its callback.
  const start = globalThis.setTimeout;
  const stop = globalThis.clearTimeout;
  const pending = new Map();
  let next = -1;
  globalThis.setTimeout = (callback, delay, ...args) => {
    const handle = next--;
    pending.set(handle, start(() => {
      if (pending.delete(handle)) callback(...args);
    }, delay));
    return handle;
  };
  globalThis.clearTimeout = handle => {
    if (!pending.has(handle)) return stop(handle);
    const timer = pending.get(handle);
    pending.delete(handle);
    stop(timer);
  };
  try {
    await exerciseSubsonic(options);
  } finally {
    globalThis.setTimeout = start;
    globalThis.clearTimeout = stop;
    for (const timer of pending.values()) stop(timer);
  }
};

async function exerciseSubsonic({ track, tone, grantKey, custodyKey, seed, dispatch }) {
  const key = 'synthetic-only-subsonic-playback-api-key';
  const cohort = await seed(track, key);
  const listening = JSON.parse(cohort);
  const origin = 'https://catalogue.example.invalid';
  const base64 = byte => Buffer.alloc(32, byte).toString('base64url');
  const probes = [];
  let unavailable = false;
  const contentRange = 'bytes 12-23/' + tone.length;

  class Hyperdrive {
    host = '127.0.0.1';
    port = 5432;
    connectionString = 'postgresql://postgres:ci-throwaway@127.0.0.1:5432/nntune_ci?sslmode=disable';
  }

  class Fetcher {
    async fetch(request) {
      assert.equal(request.url, `https://nntune-stream/play/${track}`);
      assert.equal(request.redirect, 'error');
      const auth = request.headers.get('authorization') ?? '';
      assert.match(auth, /^Bearer v4\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/);
      const [user, boundTrack, play] = Buffer.from(auth.split('.')[1], 'base64url').toString().split('|');
      assert.equal(user, 'catalogue-other');
      assert.equal(boundTrack, track);
      const range = request.headers.get('range');
      probes.push({ range, play });
      if (unavailable) return new Response(null, { status: 404 });
      const headers = {
        'content-type': 'audio/flac', 'accept-ranges': 'bytes', 'content-disposition': 'attachment',
        'set-cookie': 'fixture-cookie=discard', 'x-fixture-private': 'discard',
      };
      if (range) headers['content-range'] = contentRange;
      return new Response(range ? tone.subarray(12, 24) : tone, { status: range ? 206 : 200, headers });
    }
  }

  const env = {
    HYPERDRIVE: new Hyperdrive(), HYPERDRIVE_CACHING_DISABLED: '1',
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
    STREAM: new Fetcher(),
  };
  const fetch = (range, bindings = env, id = track) => {
    const url = new URL('/rest/stream.view', origin);
    url.search = new URLSearchParams({ f: 'json', apiKey: key, id });
    return dispatch(new Request(url, { headers: range ? { range } : undefined }), bindings);
  };
  const errorCode = async request => (await (await request).json())['subsonic-response']?.error?.code;
  const denied = JSON.stringify({ ...listening, invite_ids: [] });
  assert.equal(await errorCode(fetch(undefined, { ...env, PRIVATE_LISTENING_COHORT: denied })), 50);
  const { STREAM, ...noStream } = env;
  assert.equal(await errorCode(fetch(undefined, noStream)), 70);
  assert.equal(await errorCode(fetch(undefined, env, 'ffffffff-ffff-4fff-8fff-ffffffffffff')), 70);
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

  unavailable = true;
  assert.equal(await errorCode(fetch('bytes=12-23')), 70);
}
