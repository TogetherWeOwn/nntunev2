'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { createHmac } = require('node:crypto');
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
  let pause;
  let streamCalls = 0;
  const contentRange = 'bytes 12-23/' + tone.length;

  const stream = async request => {
    streamCalls++;
    assert.equal(request.url, `https://nntune-stream/play/${track}`);
    const auth = request.headers.get('authorization') ?? '';
    assert.ok(/^Bearer v4\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/.test(auth), 'service bearer required');
    const [user, boundTrack, play] = Buffer.from(auth.split('.')[1], 'base64url').toString().split('|');
    assert.equal(user, 'catalogue-other');
    assert.equal(boundTrack, track);
    const range = request.headers.get('range');
    probes.push({ range, play });
    if (pause) {
      const { reached, release } = pause;
      pause = undefined;
      reached.resolve();
      await release.promise;
    }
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
    hyperdrives: Object.fromEntries(['HYPERDRIVE', ...(bindings.ART_ENABLED ? ['MB_DB'] : [])]
      .map(name => [name, 'postgresql://postgres:ci-throwaway@127.0.0.1:5432/nntune_ci?sslmode=disable'])),
    outboundService: () => new Response(null, { status: 503 }),
  }), telemetry: { enabled: false } });
  const denied = JSON.stringify({ ...listening, invite_ids: [] });
  const runtime = new Miniflare(options({ ...env, PRIVATE_LISTENING_COHORT: denied }, { STREAM: stream }));
  t.after(() => runtime.dispose());
  const call = (endpoint, params, init) => {
    const url = new URL(`/rest/${endpoint}`, origin);
    url.search = new URLSearchParams({ f: 'json', ...params });
    return runtime.dispatchFetch(url.href, { ...init, signal: AbortSignal.timeout(20_000) });
  };
  const fetch = (range, id = track) => call('stream.view', { apiKey: key, id }, {
    headers: range ? { range } : undefined,
  });
  const errorCode = async request => (await (await request).json())['subsonic-response']?.error?.code;
  assert.equal(await errorCode(fetch()), 50);
  const sql = input => execFileSync('psql', [
    '-XqAt', '-h', '127.0.0.1', '-U', 'postgres', '-d', 'nntune_ci', '-v', 'ON_ERROR_STOP=1',
    '-v', `track=${track}`,
  ], {
    env: { PATH: process.env.PATH, PGPASSWORD: 'ci-throwaway' },
    input,
    timeout: 5000,
  }).toString().trim();
  // A member (not the owner's admin account) gets "not available" and no audio on every audio route.
  await runtime.setOptions(options(env, { STREAM: stream }));
  for (const [endpoint, params] of [
    ['stream.view', { id: track }], ['download.view', { id: track }],
    ['getCoverArt.view', { id: track }], ['getAvatar.view', { username: 'catalogue-other' }],
    ['getSong.view', { id: track }],
  ]) {
    const response = await call(endpoint, { apiKey: key, ...params });
    assert.match(response.headers.get('content-type'), /^application\/json/, endpoint);
    const refusal = (await response.json())['subsonic-response'];
    assert.deepEqual([refusal.status, refusal.error.code], ['failed', 50], endpoint);
    assert.match(refusal.error.message, /^Not available\. \(reference [a-f0-9]{16}\)$/, endpoint);
  }
  assert.equal(streamCalls, 0);
  sql("UPDATE public.users SET role = 'admin' WHERE id = 'catalogue-other';");
  await runtime.setOptions(options({ ...env, PRIVATE_LISTENING_COHORT: denied }, { STREAM: stream }));
  assert.equal(await errorCode(fetch()), 50);
  assert.equal(streamCalls, 0);
  await runtime.setOptions(options(env, {}));
  assert.equal(await errorCode(fetch()), 70);
  await runtime.setOptions(options(env, { STREAM: stream }));
  assert.equal(await errorCode(fetch(undefined, 'ffffffff-ffff-4fff-8fff-ffffffffffff')), 70);
  const oversized = 'a'.repeat(8192);
  assert.equal(await errorCode(call('ping.view', { apiKey: key, pad: oversized })), 10);
  assert.equal(await errorCode(call('ping.view', { apiKey: key }, {
    method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: `pad=${oversized}`,
  })), 10);
  const ignored = await call('ping.view', { apiKey: key }, {
    method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded-ignored' }, body: 'p=fixture',
  });
  assert.equal((await ignored.json())['subsonic-response'].status, 'ok');
  assert.equal((await call('ping.view', { apiKey: key }, { method: 'PROPFIND' })).status, 404);
  assert.equal(probes.length, 0);

  const hold = { reached: Promise.withResolvers(), release: Promise.withResolvers() };
  pause = hold;
  const playing = call('stream.view', {}, {
    method: 'POST', headers: { 'content-type': 'Application/X-Www-Form-Urlencoded; charset=UTF-8' },
    body: new URLSearchParams({ apiKey: key, id: track }),
  });
  try {
    await Promise.race([hold.reached.promise, playing.then(response => {
      throw new Error(`Playback returned ${response.status} before reaching STREAM`);
    })]);
    const catalogue = await call('getSong.view', { apiKey: key, id: track });
    const song = (await catalogue.json())['subsonic-response'];
    assert.equal(song.status, 'ok');
    assert.equal(song.song.id, track);
  } finally {
    hold.release.resolve();
  }
  const full = await playing;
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
  const reference = blocked.headers.get('x-request-id');
  assert.match(reference, /^[a-f0-9]{16}$/);
  assert.ok((await blocked.text()).includes(`Service unavailable. (reference ${reference})`));
  assert.equal(streamCalls, beforeRedirect + 1);

  const updateTitle = expression => sql(`UPDATE public.tracks SET title = ${expression} WHERE id = :'track';`);
  updateTitle("repeat('é', 4097)");
  assert.equal(await errorCode(call('getSong.view', { apiKey: key, id: track })), 0);
  const license = await call('getLicense.view', { apiKey: key });
  assert.equal((await license.json())['subsonic-response'].license.valid, true);
  updateTitle("'Recovered title'");
  const recovered = await call('getSong.view', { apiKey: key, id: track });
  assert.equal((await recovered.json())['subsonic-response'].song.title, 'Recovered title');

  const artist = '8192e243-a688-4e16-951d-da9beb326db9';
  const release = sql(`SELECT release_id FROM public.tracks WHERE id = :'track';`);
  assert.match(release, /^[0-9a-f-]{36}$/);
  const now = Math.floor(Date.now() / 1000);
  const claims = {
    session_id: 'artwork-fixture', user_id: 'catalogue-other',
    created_at: now, issued_at: now, expires_at: now + 300, rotation_counter: 0,
  };
  sql(`
    INSERT INTO public.sessions (id, user_id, created_at, expires_at)
      VALUES ('${claims.session_id}', '${claims.user_id}', ${claims.created_at}, ${claims.expires_at});
    INSERT INTO public.mb_artist (mbid, name) VALUES ('${artist}', 'Featured Fixture Artist');
    INSERT INTO public.mb_release (mbid, artist_mbid, title)
      VALUES ('${release}', '${artist}', 'Featured Fixture Album')
    ON CONFLICT (mbid) DO UPDATE SET artist_mbid=excluded.artist_mbid, title=excluded.title;
  `);
  const cover = id => call('getCoverArt.view', { apiKey: key, ...(id === undefined ? {} : { id }), size: '301' });
  assert.equal(await errorCode(cover(release)), 70);
  const originArt = 'https://stream-staging.nntune.com';
  const hits = [];
  const artwork = request => {
    const url = new URL(request.url);
    hits.push(url.pathname + url.search);
    return url.pathname.startsWith('/internal/art/release/')
      ? new Response('fixture cover', { headers: { 'content-type': 'image/png' } })
      : new Response(null, { status: 404 });
  };
  await runtime.setOptions(options({ ...env, ART_ENABLED: '1', ART_PUBLIC_ORIGIN: originArt },
    { STREAM: stream, ART_MB: artwork }));
  assert.equal(await errorCode(cover()), 10);
  assert.equal(await errorCode(cover('ffffffff-ffff-4fff-8fff-ffffffffffff')), 70);
  assert.equal(await errorCode(call('getCoverArt.view', { apiKey: key, id: release, size: '0' })), 0);
  assert.deepEqual(hits, []);
  assert.equal(await (await cover(release)).text(), 'fixture cover');
  const formCover = await call('getCoverArt.view', {}, {
    method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({ apiKey: key, id: release, size: '1200' }),
  });
  assert.equal(await formCover.text(), 'fixture cover');
  const miss = await cover(`artist:${artist}`);
  assert.equal(miss.headers.get('content-type'), 'image/png');
  assert.equal(miss.headers.get('cache-control'), 'private, max-age=60');
  assert.deepEqual(hits, [`/internal/art/release/${release}?size=500`, `/internal/art/release/${release}?size=1200`,
    `/internal/art/artist/${artist}?size=500`]);

  const result = async (endpoint, id) => (await (await call(endpoint, { apiKey: key, id })).json())['subsonic-response'];
  const song = (await result('getSong.view', track)).song;
  assert.equal(song.artist, 'Featured Fixture Artist');
  assert.equal(song.album, 'Featured Fixture Album');
  for (const [kind, endpoint, id] of [['artist', 'getArtistInfo', artist], ['release', 'getAlbumInfo', release]]) {
    const info = (await result(endpoint, id))[kind === 'artist' ? 'artistInfo' : 'albumInfo'];
    assert.deepEqual([info.smallImageUrl, info.mediumImageUrl, info.largeImageUrl],
      [250, 500, 1200].map(size => `${originArt}/v1/art/${kind}/${id}/${size}`));
  }

  const payload = Buffer.from(JSON.stringify(claims)).toString('base64url');
  const signature = createHmac('sha256', Buffer.from(env.SESSION_SECRET_BASE64, 'base64url'))
    .update(payload).digest('base64url');
  const catalogue = async path => {
    const response = await runtime.dispatchFetch(`${origin}/v1/${path}`, {
      headers: { cookie: `__Host-nntune-session=${payload}.${signature}` },
      signal: AbortSignal.timeout(20_000),
    });
    assert.equal(response.status, 200);
    return response.json();
  };
  const album = (await catalogue('releases')).find(row => row.mbid === release);
  assert.equal(album.title, 'Featured Fixture Album');
  assert.equal(album.artist, 'Featured Fixture Artist');
  assert.equal(album.art_url, `${originArt}/v1/art/release/${release}/500`);
  const performer = (await catalogue('artists')).find(row => row.mbid === artist);
  assert.equal(performer.image_url, `${originArt}/v1/art/artist/${artist}/500`);
});
