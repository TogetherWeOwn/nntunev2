'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { createHmac } = require('node:crypto');
const { test } = require('node:test');
const scopedStorageKeys = require('../../../ingest/tests/fixtures/staging_s3_credentials.cjs');
const { connect } = require('../../../ingest/tests/fixtures/catalogue_postgres_socket.cjs');
const loadWorker = require('../../../ingest/tests/fixtures/worker_fixture_wasm.cjs');
const {
  private_trial_dispatch_test: dispatch, private_trial_store_test: storeConnected,
  private_trial_upload_storage_test: uploadStorage,
  programmatic_storage_configured_test: programmaticStorageConfigured,
  programmatic_completion_worker_test: completeProgrammatic,
} = loadWorker(process.env.PRIVATE_TRIAL_DISPATCH_WASM_JS, true);
// Register the dispatcher first so it installs the reviewed overlay before
// the completion cases open their separate fixture writer.
require('./programmatic_ingest_dispatch_wasm.cjs')(dispatch);
require('./programmatic_completion_wasm.cjs')(completeProgrammatic);
require('./owner_album_upload_wasm.cjs')(dispatch, () => {
  // The fixture creates its own database and role, so it runs only on the disposable server.
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  assert.equal(process.env.RUNNER_ENVIRONMENT, 'github-hosted');
  assert.equal(process.env.DATABASE_URL, 'postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci');
  return { port: 5432, connect };
});

const origin = 'https://staging.nntune.com';
const byteLimit = 177175;
const request = (length) => new Request(origin + '/v1/admin/private-trial/upload', {
  method: 'POST',
  headers: { origin, 'content-length': String(length) },
  body: new Uint8Array(length),
});
const identityUrl = origin + '/v1/admin/private-trial/db-identity';
const identityToken = Buffer.alloc(32, 45).toString('base64url');
const identityRequest = (method = 'POST', bearer = identityToken, url = identityUrl) =>
  new Request(url, { method, headers: { authorization: `Bearer ${bearer}` } });

test('public artwork fills from the artwork service once, then serves from the edge cache', async () => {
  const edge = new Map();
  globalThis.caches = {
    default: {
      // The Cache API hands back responses whose headers cannot be changed.
      match: async (key) => {
        const hit = edge.get(String(key))?.clone();
        const frozen = () => { throw new TypeError("Can't modify immutable headers."); };
        return hit && Object.defineProperties(hit, {
          headers: { value: Object.assign(hit.headers, { set: frozen, append: frozen, delete: frozen }) },
        });
      },
      put: async (key, response) => { edge.set(String(key), response); },
    },
  };
  const hits = [];
  class Fetcher {
    async fetch(url, init) {
      assert.equal(init, undefined);
      const request = new URL(url);
      assert.equal(request.search, '?size=500');
      hits.push(request.pathname);
      return hits.length === 1
        ? new Response('cached cover bytes', { headers: { 'content-type': 'image/jpeg' } })
        : new Response(null, { status: 404 });
    }
  }
  const root = 'https://stream-staging.nntune.com';
  const env = { ART_ENABLED: '1', ART_PUBLIC_ORIGIN: root, ART_MB: new Fetcher() };
  const id = 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee';
  const image = (path, method) => new Request(`${root}/v1/art/${path}`, { method });
  assert.equal((await dispatch(image(`release/${id}/500`), {})).status, 404);
  const hit = await dispatch(image(`release/${id}/500`), env);
  assert.deepEqual([hit.status, hit.headers.get('content-type')], [200, 'image/jpeg']);
  assert.equal(await hit.text(), 'cached cover bytes');
  assert.match(hit.headers.get('cache-control'), /s-maxage=2592000/);
  const again = await dispatch(image(`release/${id}/500`), env);
  assert.equal(again.status, 200);
  assert.ok(again.headers.get('x-trace-id'), 'an edge hit still carries the request reference');
  assert.equal(await again.text(), 'cached cover bytes');
  const miss = await dispatch(image(`artist/${id}/500`), env);
  const placeholderUrl = `${root}/v1/art/placeholder`;
  const placeholder = await dispatch(new Request(placeholderUrl), env);
  assert.deepEqual([miss.status, miss.headers.get('content-type')], [200, 'image/png']);
  assert.equal(miss.headers.get('content-location'), placeholderUrl);
  assert.deepEqual(await miss.arrayBuffer(), await placeholder.arrayBuffer());
  const head = await dispatch(image('placeholder', 'HEAD'), env);
  assert.equal((await head.arrayBuffer()).byteLength, 0);
  assert.deepEqual(hits, [`/internal/art/release/${id}`, `/internal/art/artist/${id}`]);
});

test('member artwork requires the flag and authentication before a fill', async () => {
  const key = Buffer.alloc(32, 31).toString('base64url');
  class Fetcher {
    async fetch() { assert.fail('an unauthorized request must not reach the artwork service'); }
  }
  const env = {
    HYPERDRIVE_CACHING_DISABLED: '1', RP_ID: 'staging.nntune.com', RP_ORIGIN: origin,
    SESSION_SECRET_BASE64: key, VAULT_KEK_BASE64: key, VAULT_KEK_VERSION: '1',
    ART_PUBLIC_ORIGIN: 'https://stream-staging.nntune.com', ART_MB: new Fetcher(),
  };
  const id = 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee';
  const release = `${origin}/v1/releases/${id}/art`;
  const artist = `${origin}/v1/artists/${id}/image`;
  const enabled = { ...env, ART_ENABLED: '1' };
  assert.equal((await dispatch(new Request(release), env)).status, 404);
  const preflight = await dispatch(new Request(release, { method: 'OPTIONS', headers: { origin } }), enabled);
  assert.equal(preflight.status, 204);
  assert.equal(preflight.headers.get('access-control-allow-origin'), origin);
  assert.equal((await dispatch(new Request(release), enabled)).status, 401);
  assert.equal((await dispatch(new Request(release, { headers: { authorization: 'Bearer invalid' } }), enabled)).status, 404);
  assert.equal((await dispatch(new Request(`${release}?credit=1`), enabled)).status, 400);
  assert.equal((await dispatch(new Request(`${artist}?credit=1`), enabled)).status, 401);
});

test('releases and artists need the session library to fill artwork; any release group may', async () => {
  const database = 'postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci';
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  assert.equal(process.env.RUNNER_ENVIRONMENT, 'github-hosted');
  assert.equal(process.env.DATABASE_URL, database);
  const key = Buffer.alloc(32, 31);
  const now = Math.floor(Date.now() / 1000);
  const expires = now + 300;
  const id = (n) => `f2610000-0000-4000-8000-0000000000${n}`;
  execFileSync('psql', [`${database}?hostaddr=127.0.0.1`, '-Xwq', '-v', 'ON_ERROR_STOP=1', '-c', `
    INSERT INTO public.users (id, email, created_at) VALUES
      ('art-member', 'art-member@example.test', ${now}),
      ('art-unrelated', 'art-unrelated@example.test', ${now});
    INSERT INTO public.sessions (id, user_id, created_at, expires_at) VALUES
      ('art-session', 'art-member', ${now}, ${expires});
    INSERT INTO public.mb_artist (mbid, name) VALUES
      ('${id(13)}', 'Fixture Artist'), ('${id(23)}', 'Other Artist');
    INSERT INTO public.mb_release_group (mbid, name) VALUES
      ('${id(12)}', 'Fixture Group'), ('${id(22)}', 'Other Group');
    INSERT INTO public.mb_release (mbid, title, release_group_mbid, artist_mbid) VALUES
      ('${id(11)}', 'Fixture Release', '${id(12)}', '${id(13)}'),
      ('${id(21)}', 'Other Release', '${id(22)}', '${id(23)}');
    INSERT INTO public.library (idempotency_key, job_id, user_id, release_mbid) VALUES
      ('art-local', 'art-local', 'art-member', '${id(11)}'),
      ('art-other', 'art-other', 'art-unrelated', '${id(21)}');
  `], { env: { PATH: process.env.PATH } });
  const payload = Buffer.from(JSON.stringify({
    session_id: 'art-session', user_id: 'art-member', created_at: now, issued_at: now,
    expires_at: expires, rotation_counter: 0,
  })).toString('base64url');
  const signature = createHmac('sha256', key).update(payload).digest('base64url');
  const cookie = `__Host-nntune-session=${payload}.${signature}`;
  class Hyperdrive {
    host = '127.0.0.1';
    port = 5432;
    connectionString = `${database}?sslmode=disable`;
  }
  const calls = [];
  let colours = null;
  class Fetcher {
    async fetch(input, init) {
      assert.equal(init, undefined);
      const { pathname, search } = new URL(input);
      calls.push([pathname.toLowerCase(), search]);
      if (search.includes('credit=1')) return Response.json({ license: 'CC BY 4.0' });
      if (pathname === '/internal/art/colors') {
        return colours ? Response.json(colours) : new Response(null, { status: 503 });
      }
      if (pathname.startsWith('/internal/art/release-group/')) return new Response(null, { status: 404 });
      return new Response('fixture image', { headers: { 'content-type': 'image/png' } });
    }
  }
  const publicOrigin = 'https://stream-staging.nntune.com';
  const env = {
    HYPERDRIVE_CACHING_DISABLED: '1', RP_ID: 'staging.nntune.com', RP_ORIGIN: origin,
    SESSION_SECRET_BASE64: key.toString('base64url'), VAULT_KEK_BASE64: key.toString('base64url'),
    VAULT_KEK_VERSION: '1', ART_ENABLED: '1', ART_PUBLIC_ORIGIN: publicOrigin,
    HYPERDRIVE: new Hyperdrive(), MB_DB: new Hyperdrive(), ART_MB: new Fetcher(),
  };
  const art = (path, bindings = env) =>
    dispatch(new Request(origin + '/v1/' + path, { headers: { cookie } }), bindings);
  for (const path of [`releases/${id(21)}/art`, `artists/${id(23)}/image`]) {
    assert.equal((await art(path)).status, 200, 'catalogue art is not member-scoped');
  }
  const release = await art(`releases/${id(11).toUpperCase()}/art`);
  assert.equal(release.headers.get('content-location'), `${publicOrigin}/v1/art/release/${id(11)}/500`);
  assert.equal(await release.text(), 'fixture image');
  const group = await art(`release-groups/${id(12)}/art`);
  assert.equal(group.headers.get('content-location'), `${publicOrigin}/v1/art/placeholder`);
  assert.equal(group.headers.get('cache-control'), 'private, max-age=60');
  const artist = await art(`artists/${id(13)}/image?size=250&credit=1`);
  assert.deepEqual(await artist.json(), { license: 'CC BY 4.0' });
  const open = await art(`release-groups/${id(22)}/art`);
  assert.equal(open.headers.get('content-location'), `${publicOrigin}/v1/art/placeholder`);
  assert.deepEqual(calls, [
    [`/internal/art/release/${id(21)}`, '?size=500'],
    [`/internal/art/artist/${id(23)}`, '?size=500'],
    [`/internal/art/release/${id(11)}`, '?size=500'],
    [`/internal/art/release-group/${id(12)}`, '?size=500'],
    [`/internal/art/artist/${id(13)}`, '?size=250&credit=1'],
    [`/internal/art/release-group/${id(22)}`, '?size=500'],
  ]);
  calls.length = 0;
  const { ART_ENABLED: _, ...artOff } = env;
  const read = async (path, bindings) => {
    const response = await art(path, bindings);
    assert.equal(response.status, 200, path);
    const body = await response.json();
    const row = body.release ?? body.find(({ mbid }) => mbid === id(11));
    return [row.title, row.art_url, row.cover_dominant_color];
  };
  const reads = ['releases', `releases/${id(11)}`];
  for (const path of reads) {
    assert.deepEqual(await read(path, artOff), ['Fixture Release', `/v1/releases/${id(11)}/art`, null]);
  }
  assert.deepEqual(calls, [], 'artwork off: no colour read');
  const artUrl = `${publicOrigin}/v1/art/release/${id(11)}/500`;
  for (const path of reads) {
    colours = null;
    assert.deepEqual(await read(path), ['Fixture Release', artUrl, null], 'a failed colour read leaves the field null');
    colours = { [id(11)]: '#2080c0' };
    assert.deepEqual(await read(path), ['Fixture Release', artUrl, '#2080c0']);
  }
  assert.deepEqual(calls, Array(4).fill(['/internal/art/colors', `?release=${id(11)}`]));
  assert.equal((await art(`releases/${id(11)}/art`)).status, 200, 'the instance still serves after catalogue reads');
});

test('production programmatic routes require the arm, production bucket and both exact origins', async () => {
  const apex = 'https://nntune.com';
  const armed = { RP_ORIGIN: apex, PROGRAMMATIC_INGEST_S3_BUCKET: 'nntune-prod',
    PROGRAMMATIC_INGEST_PRODUCTION_ENABLED: 'true' };
  const check = (origin, env) => dispatch(new Request(`${origin}/v1/ingest/sessions`, { method: 'POST' }), env);
  const admitted = await check(apex, armed);
  assert.equal(admitted.status, 401);
  assert.deepEqual(await errorPayload(admitted), { error: 'unauthenticated' });
  for (const [origin, override] of [
    [apex, { PROGRAMMATIC_INGEST_PRODUCTION_ENABLED: 'false' }],
    [apex, { PROGRAMMATIC_INGEST_S3_BUCKET: 'nntune-staging' }],
    [apex, { RP_ORIGIN: 'https://staging.nntune.com' }],
    [apex, { NNTUNE_STAGE: 'staging' }],
    ['https://staging.nntune.com', {}],
    ['https://nntune.com:8443', {}],
  ]) {
    const refused = await check(origin, { ...armed, ...override });
    assert.equal(refused.status, 404);
    assert.deepEqual(await errorPayload(refused), { error: 'not_found' });
  }
});

test('programmatic writers require the credential pair for the selected provider', () => {
  const scope = '00112233-4455-4677-8899-aabbccddeeff';
  const base = {
    NATIVE_REST_PEPPER_BASE64: Buffer.alloc(32, 91).toString('base64url'),
    NATIVE_REST_PEPPER_VERSION: '1',
    PROGRAMMATIC_INGEST_POLICY: JSON.stringify({ environment: scope, library: scope,
      configuration: scope, root_version: scope, credentials: [{ id: 'fixture', hmac_sha256: 'a'.repeat(64) }] }),
    PROGRAMMATIC_INGEST_S3_ORIGIN: 'https://s3.kofra.app', PROGRAMMATIC_INGEST_S3_REGION: 'us-east-1',
  };
  const kofra = { KOFRA_S3_RW_ACCESS_KEY_ID: 'FixtureWriter', KOFRA_S3_RW_SECRET_ACCESS_KEY: 'synthetic-key' };
  const legacy = { PROGRAMMATIC_INGEST_S3_ACCESS_KEY_ID: 'FixtureLegacy', PROGRAMMATIC_INGEST_S3_SECRET_ACCESS_KEY: 'synthetic-legacy-key' };
  for (const bucket of ['nntune-staging', 'nntune-prod', 'programmatic-fixture']) {
    const selected = { ...base, PROGRAMMATIC_INGEST_S3_BUCKET: bucket };
    const isKofra = bucket !== 'programmatic-fixture';
    assert.equal(programmaticStorageConfigured({ ...selected, ...kofra }), isKofra);
    assert.equal(programmaticStorageConfigured({ ...selected, ...legacy }), !isKofra);
    assert.equal(programmaticStorageConfigured(selected), false);
  }
});

test('armed Kofra upload requires its scoped writer bindings and bucket', (t) => {
  const bucket = 'nntune-staging';
  const env = {
    PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS: 'true', PRIVATE_PLAYBACK_S3_BUCKET: bucket,
  };
  const keys = scopedStorageKeys(t, 'api', 'FixtureWriter', 'synthetic-writer-key');
  assert.equal(uploadStorage({ ...env, ...keys }, bucket), true);
  assert.equal(uploadStorage({ ...env, PRIVATE_TRIAL_S3_ACCESS_KEY_ID: 'FixtureWriter',
    PRIVATE_TRIAL_S3_SECRET_ACCESS_KEY: 'synthetic-writer-key' }, bucket), false);
  assert.equal(uploadStorage({ ...env, ...keys, PRIVATE_PLAYBACK_S3_BUCKET: 'nntunev2-private-fixtures-staging' }, bucket), false);
});

function identityEnv(mode) {
  const now = Math.floor(Date.now() / 1000);
  return {
    QA_CODE_SEAM: '1',
    PRIVATE_TRIAL_IDENTITY_MODE: mode,
    PRIVATE_TRIAL_IDENTITY_RUNNER: `v1:${now - 60}:${now + 60}:${identityToken}`,
  };
}

async function errorPayload(response) {
  const { request_id, ...body } = await response.json();
  assert.match(request_id, /^[0-9a-f]{16}$/);
  assert.equal(request_id, response.headers.get('x-request-id'));
  return body;
}

test('programmatic ingest routes are dormant until staging and the explicit flag agree', async () => {
  const base = origin + '/v1/ingest/sessions';
  const id = '12345678-1234-4123-8123-123456789abc';
  const paths = [['POST', base], ['GET', `${base}/${id}`],
    ['POST', `${base}/${id}/abort`], ['POST', `${base}/${id}/parts/1`],
    ['POST', `${base}/${id}/complete`]];
  const call = (method, url, env) => dispatch(new Request(url, { method }), env);
  for (const env of [{}, { NNTUNE_STAGE: 'staging' }, {
    NNTUNE_STAGE: 'production', INGEST_STAGING_ENABLED: 'true',
  }]) {
    for (const [method, url] of paths) {
      const response = await call(method, url, env);
      assert.equal(response.status, 404);
      assert.equal(response.headers.get('cache-control'), 'no-store');
      assert.deepEqual(await errorPayload(response), { error: 'not_found' });
    }
  }
  const armed = { NNTUNE_STAGE: 'staging', INGEST_STAGING_ENABLED: 'true' };
  for (const [method, url] of paths) {
    const response = await call(method, url, armed);
    assert.equal(response.status, 401);
    assert.equal(response.headers.get('cache-control'), 'no-store');
    assert.deepEqual(await errorPayload(response), { error: 'unauthenticated' });
  }
  assert.equal((await call('POST', base + '?unexpected=1', armed)).status, 400);
  const missingPolicy = await dispatch(new Request(base, {
    method: 'POST', headers: { authorization: `Bearer ntk_${'A'.repeat(43)}` },
  }), armed);
  assert.equal(missingPolicy.status, 503);
  assert.equal(missingPolicy.headers.get('cache-control'), 'no-store');
  assert.deepEqual(await errorPayload(missingPolicy), { error: 'unavailable' });
});

test('private trial requires every staging arm before reading its bounded body', async () => {
  const key = Buffer.alloc(32, 31).toString('base64url');
  const env = {
    HYPERDRIVE_CACHING_DISABLED: '1', RP_ID: 'staging.nntune.com', RP_ORIGIN: origin,
    SESSION_SECRET_BASE64: key, VAULT_KEK_BASE64: key, VAULT_KEK_VERSION: '1',
    NNTUNE_STAGE: 'staging', PRIVATE_TRIAL_UPLOAD_ENABLED: 'true',
    PRIVATE_PLAYBACK_ENABLED: 'true',
    PRIVATE_TRIAL_UPLOAD_TARGET: JSON.stringify({
      invite_id: 1, job_id: 'synthetic', session_id: '', object_id: '', generation_id: '',
      map_id: '', credential_id: 'fixture', title: 'Synthetic', release_mbid: '',
    }),
  };
  for (const flag of ['NNTUNE_STAGE', 'PRIVATE_TRIAL_UPLOAD_ENABLED',
    'PRIVATE_PLAYBACK_ENABLED', 'PRIVATE_TRIAL_UPLOAD_TARGET']) {
    const unarmed = request(byteLimit);
    const without = { ...env };
    delete without[flag];
    const expected = flag === 'NNTUNE_STAGE' ? 500 : 404;
    assert.equal((await dispatch(unarmed, without)).status, expected, flag);
    assert.equal(unarmed.bodyUsed, false, flag);
  }

  const exact = request(byteLimit);
  assert.equal((await dispatch(exact, env)).status, 404, 'missing cohort');
  assert.equal(exact.bodyUsed, true);

  const over = request(byteLimit + 1);
  assert.equal((await dispatch(over, env)).status, 400);
  assert.equal(over.bodyUsed, false);
});

test('production music fixture gates its upload before publication', async () => {
  const database = 'postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci';
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  assert.equal(process.env.RUNNER_ENVIRONMENT, 'github-hosted');
  assert.equal(process.env.DATABASE_URL, database);
  const apex = 'https://nntune.com';
  const key = Buffer.alloc(32, 67);
  const now = Math.floor(Date.now() / 1000);
  const expires = now + 300;
  const id = (n) => `f2610000-0000-4000-8000-0000000000${n}`;
  const plan = {
    owner: 'music-owner', expires_at: expires,
    tracks: [1, 2].map((n) => ({
      recording: id(10 + n), release: id(13), disc: 1, track: n,
      title: 'Synthetic tone', artist: 'Synthetic artist', album: 'Synthetic album',
    })),
  };
  const cohort = {
    owner_user_id: plan.owner, invite_ids: [1], expires_at: expires,
    library_scope: { environment_id: id(14), library_id: id(15) },
  };
  class Hyperdrive {
    host = '127.0.0.1';
    port = 5432;
    connectionString = `${database}?sslmode=disable`;
  }
  const env = {
    HYPERDRIVE_CACHING_DISABLED: '1', RP_ID: 'nntune.com', RP_ORIGIN: apex,
    SESSION_SECRET_BASE64: key.toString('base64url'), VAULT_KEK_BASE64: key.toString('base64url'),
    VAULT_KEK_VERSION: '1', HYPERDRIVE: new Hyperdrive(),
    MUSIC_P1_FIXTURE_ENABLED: '1', MUSIC_P1_FIXTURE_PLAN: JSON.stringify(plan),
    PRIVATE_LISTENING_COHORT: JSON.stringify(cohort),
  };
  const upload = ({ method = 'POST', url = apex, cookie, body = new Uint8Array(byteLimit) } = {}) =>
    new Request(`${url}/v1/admin/music-fixture/upload`, {
      method,
      headers: { origin: apex, ...(cookie ? { cookie } : {}),
        ...(method === 'POST' ? { 'content-length': String(body.length) } : {}) },
      ...(method === 'POST' ? { body } : {}),
    });
  for (const [label, variables, requestOptions] of [
    ['flag off', { MUSIC_P1_FIXTURE_ENABLED: '0' }],
    ['URL off apex', {}, { url: origin }],
    ['configured origin off apex', { RP_ID: 'staging.nntune.com', RP_ORIGIN: origin }],
    ['wrong method', {}, { method: 'GET' }],
    ['headless on', { HEADLESS_PLAYBACK: 'true' }],
    ['fulfilment on', { REQUEST_FULFILMENT_ENABLED: '1' }],
    ['invalid plan', { MUSIC_P1_FIXTURE_PLAN: '{' }],
    ['expired plan', { MUSIC_P1_FIXTURE_PLAN: JSON.stringify({ ...plan, expires_at: now - 1 }) }],
  ]) {
    const request = upload(requestOptions);
    assert.equal((await dispatch(request, { ...env, ...variables })).status, 404, label);
    assert.equal(request.bodyUsed, false, label);
  }
  const { MUSIC_P1_FIXTURE_PLAN: _missing, ...withoutPlan } = env;
  const unplanned = upload();
  assert.equal((await dispatch(unplanned, withoutPlan)).status, 404);
  assert.equal(unplanned.bodyUsed, false);

  execFileSync('psql', [`${database}?hostaddr=127.0.0.1`, '-Xwq', '-v', 'ON_ERROR_STOP=1', '-c', `
    INSERT INTO public.users (id, email, role, created_at) VALUES
      ('music-owner', 'music-owner@example.test', 'admin', ${now}),
      ('music-other', 'music-other@example.test', 'admin', ${now});
    INSERT INTO public.sessions (id, user_id, created_at, expires_at) VALUES
      ('music-fresh', 'music-owner', ${now}, ${expires}),
      ('music-stale', 'music-owner', ${now - 601}, ${expires}),
      ('music-unrelated', 'music-other', ${now}, ${expires});
  `], { env: { PATH: process.env.PATH } });
  const session = (session_id, user_id, created_at = now) => {
    const payload = Buffer.from(JSON.stringify({
      session_id, user_id, created_at, issued_at: created_at, expires_at: expires, rotation_counter: 0,
    })).toString('base64url');
    const signature = createHmac('sha256', key).update(payload).digest('base64url');
    return `__Host-nntune-session=${payload}.${signature}`;
  };
  const owner = session('music-fresh', plan.owner);
  const call = (cookie, selected = cohort, body) => dispatch(upload({ cookie, body }), {
    ...env, PRIVATE_LISTENING_COHORT: JSON.stringify(selected),
  });
  assert.equal((await call()).status, 404);
  assert.equal((await call(session('music-unrelated', 'music-other'))).status, 404);
  assert.equal((await call(session('music-stale', plan.owner, now - 601))).status, 401);
  const { library_scope: _scope, ...unscoped } = cohort;
  for (const selected of [unscoped, { ...cohort, expires_at: now - 1 },
    { ...cohort, invite_ids: [] }, { ...cohort, owner_user_id: 'music-other' }]) {
    assert.equal((await call(owner, selected)).status, 404);
  }
  assert.equal((await call(owner)).status, 400, 'fixture-sized body with the wrong digest');
  assert.equal((await call(owner, cohort, new Uint8Array(byteLimit + 1))).status, 400, 'body over the cap');
});

test('the database identity probe requires the disarmed mode, exact staging URL and runner bearer', async () => {
  const env = identityEnv('all');
  const call = (overrides = {}, method, bearer, url) =>
    dispatch(identityRequest(method, bearer, url), { ...env, ...overrides });

  assert.equal((await call({ QA_CODE_SEAM: '' })).status, 404);
  assert.equal((await call({ PRIVATE_TRIAL_IDENTITY_MODE: '' })).status, 404);
  assert.equal((await call({ PRIVATE_TRIAL_UPLOAD_ENABLED: 'true' })).status, 404);
  assert.equal((await call({ PRIVATE_PLAYBACK_ENABLED: 'true' })).status, 404);
  assert.equal((await call({}, 'GET')).status, 404);
  const unauthorized = await call({}, 'POST', 'a'.repeat(43));
  assert.equal(unauthorized.status, 404);
  assert.equal(Object.hasOwn(await unauthorized.json(), 'diagnostic'), false);
  assert.equal((await call({}, 'POST', identityToken, identityUrl.replace(origin, 'https://other.example.test'))).status, 404);
  const admitted = await call();
  assert.equal(admitted.status, 503);
  assert.equal(admitted.headers.get('cache-control'), 'no-store');
  assert.deepEqual((await admitted.json()).diagnostic, {
    binding: null, phase: 'version_metadata', error_class: 'missing_or_invalid_binding', sqlstate: null,
  });
});

test('the protected upload probe diagnoses the native Hyperdrive socket and startup', async (t) => {
  const logs = t.mock.method(console, 'log', () => {});
  const binding = 'PRIVATE_TRIAL_UPLOAD_DB';
  const role = 'synthetic_worker_role';
  const privateDetail = 'synthetic-only-postgres-error-detail';
  const sha = '1'.repeat(40);
  const env = {
    ...identityEnv('upload'),
    BUILD_SHA: sha,
    PRIVATE_TRIAL_IDENTITY_VERSION: { id: 'test-version' },
  };
  const call = async (phase, error_class, sqlstate = null) => {
    const response = await dispatch(identityRequest(), env);
    assert.equal(response.status, 503);
    const diagnostic = { binding, phase, error_class, sqlstate };
    assert.deepEqual(await errorPayload(response), {
      code: 'service_unavailable', message: 'service unavailable', retryable: true,
      build_sha: sha, diagnostic,
    });
    const records = logs.mock.calls.map(({ arguments: args }) => JSON.parse(args[0]));
    const line = records.findLast(({ event }) => event === 'api.private_trial.identity_failed');
    assert.equal(line.event, 'api.private_trial.identity_failed');
    assert.deepEqual(line.fields, { ...diagnostic, build_sha: sha });
    assert.equal(records.at(-1).trace_id, line.trace_id);
  };

  await call('role_env', 'missing_or_invalid_binding');
  env[binding + '_ROLE'] = role;
  await call('hyperdrive_binding', 'missing_or_invalid_binding');

  let startup;
  let connectionAttempts = 0;
  class Hyperdrive {
    user = 'edge_user';
    database = 'edge_db';
    password = 'synthetic-only-password-with-@:[]';
    connect() {
      if (++connectionAttempts === 1) throw new Error(privateDetail);
      const error = Buffer.from(`SFATAL\0C28P01\0M${privateDetail}\0\0`);
      const frame = Buffer.alloc(5 + error.length);
      frame[0] = 'E'.charCodeAt(0);
      frame.writeUInt32BE(error.length + 4, 1);
      error.copy(frame, 5);
      const readable = new ReadableStream({
        start(controller) { controller.enqueue(frame); controller.close(); },
      });
      return {
        opened: Promise.resolve({}),
        readable,
        writable: new WritableStream({ write(chunk) { startup = Buffer.from(chunk); } }),
      };
    }
  }
  const target = env[binding] = new Hyperdrive();
  target.database = '';
  await call('binding_identity', 'invalid_binding_database');
  target.database = 'edge\0db';
  await call('binding_identity', 'invalid_binding_database');
  target.database = 'edge_db';
  target.user = undefined;
  await call('binding_identity', 'invalid_binding_user');
  target.user = 'edge\0user';
  await call('binding_identity', 'invalid_binding_user');
  assert.equal(connectionAttempts, 0);
  target.user = 'edge_user';
  await call('edge_connect', 'socket');
  await call('postgres_startup_auth', 'authentication', '28P01');
  assert.equal(startup.readUInt32BE(4), 196608, 'send a PostgreSQL startup frame on the edge socket');
  assert.ok(startup.includes(Buffer.from('user\0edge_user\0database\0edge_db\0')));
});

test('the native Hyperdrive socket returns the disposable PostgreSQL identity', async (t) => {
  const binding = 'PRIVATE_TRIAL_UPLOAD_DB';
  const user = 'trial_identity_fixture';
  const switchedLogin = 'trial_identity_switched_login';
  const database = 'nntunev2_staging';
  const pins = process.env.TRIAL_IDENTITY_OIDS ?? '';
  assert.match(pins, /^[1-9][0-9]*\|[1-9][0-9]*$/);
  const [databaseOid, roleOid] = pins.split('|').map(Number);
  assert.match(process.env.TRIAL_APP_ROLE_OID ?? '', /^[1-9][0-9]*$/);
  assert.notEqual(databaseOid, roleOid);
  const sha = '1'.repeat(40);
  const version = 'test-version';
  class Hyperdrive {
    user = 'edge_user';
    database = 'edge_db';
    password = 'ci-throwaway';
    connections = 0;

    constructor(originDatabase, originUser, test) {
      this.originDatabase = originDatabase;
      this.originUser = originUser;
      this.test = test;
    }

    connect() {
      this.connections++;
      const socket = connect({ hostname: '127.0.0.1', port: 5432 }, { secureTransport: 'off' });
      this.test.after(() => socket.close());
      const writer = socket.writable.getWriter();
      let started = false;
      const writable = new WritableStream({
        write: (chunk) => {
          if (started) return writer.write(chunk);
          started = true;
          // Model the edge mapping startup credentials to the configured origin.
          const frame = Buffer.from(chunk);
          assert.equal(frame.readUInt32BE(4), 196608);
          const edge = 'user\0edge_user\0database\0edge_db\0';
          const params = frame.subarray(8).toString();
          assert.ok(params.includes(edge));
          const mapped = Buffer.concat([frame.subarray(0, 8), Buffer.from(params.replace(
            edge, `user\0${this.originUser}\0database\0${this.originDatabase}\0`,
          ))]);
          mapped.writeUInt32BE(mapped.length, 0);
          return writer.write(mapped);
        },
      });
      return { ...socket, writable, opened: Promise.resolve({}) };
    }
  }
  const call = (test, originDatabase, originUser, pinnedUser) => dispatch(identityRequest(), {
    ...identityEnv('upload'),
    BUILD_SHA: sha,
    PRIVATE_TRIAL_IDENTITY_VERSION: { id: version },
    [binding + '_ROLE']: pinnedUser,
    [binding]: new Hyperdrive(originDatabase, originUser, test),
  });
  const response = await call(t, database, user, user);
  const body = await response.json();
  assert.equal(response.status, 200, JSON.stringify(body));
  assert.deepEqual(body, {
    build_sha: sha, version_id: version, rows: [[binding, [database, databaseOid, user, roleOid, user, roleOid]]],
  });
  // The switched login has trial_identity_fixture as its default effective role.
  for (const [name, originDatabase, originUser, pinnedUser, errorClass] of [
    ['wrong database', 'postgres', user, user, 'database_mismatch'],
    ['wrong session user', database, switchedLogin, user, 'user_mismatch'],
    ['wrong current user', database, switchedLogin, switchedLogin, 'user_mismatch'],
  ]) {
    await t.test(name, async (subtest) => {
      const response = await call(subtest, originDatabase, originUser, pinnedUser);
      assert.equal(response.status, 503);
      assert.deepEqual(await errorPayload(response), {
        code: 'service_unavailable', message: 'service unavailable', retryable: true,
        build_sha: sha,
        diagnostic: { binding, phase: 'role_query', error_class: errorClass, sqlstate: null },
      });
    });
  }

  await t.test('armed application store uses the pinned isolated database', { timeout: 20_000 }, async (subtest) => {
    const app = new Hyperdrive(database, 'nntune_trial_app', subtest);
    const env = {
      RP_ORIGIN: origin,
      NNTUNE_STAGE: 'staging', PRIVATE_TRIAL_UPLOAD_ENABLED: 'true', PRIVATE_PLAYBACK_ENABLED: 'true',
      PRIVATE_TRIAL_APP_DB: app, PRIVATE_TRIAL_DATABASE_OID: String(databaseOid),
    };
    assert.equal(await storeConnected(env, false), true, 'pinned application connection');
    assert.equal(app.connections, 1);

    const noOid = { ...env };
    delete noOid.PRIVATE_TRIAL_DATABASE_OID;
    assert.equal(await storeConnected(noOid, false), false, 'missing database OID');
    assert.equal(await storeConnected({ ...env, PRIVATE_TRIAL_DATABASE_OID: '0' }, false), false, 'zero database OID');
    assert.equal(await storeConnected({ ...env, PRIVATE_TRIAL_UPLOAD_ENABLED: 'invalid' }, false), false, 'invalid arm');
    assert.equal(app.connections, 1);

    assert.equal(await storeConnected({ ...env, PRIVATE_TRIAL_DATABASE_OID: String(databaseOid + 1) }, false), false);
    assert.equal(app.connections, 2);
    const wrongRole = new Hyperdrive(database, user, subtest);
    assert.equal(await storeConnected({ ...env, PRIVATE_TRIAL_APP_DB: wrongRole }, false), false, 'wrong login');
    assert.equal(wrongRole.connections, 1);

    let sharedReads = 0;
    const billing = { ...env, get HYPERDRIVE() { sharedReads++; return undefined; } };
    assert.equal(await storeConnected(billing, true), false, 'armed billing connection');
    assert.equal(sharedReads, 0, 'armed billing must refuse before looking up the shared binding');
  });

  await t.test('disarmed app probe reads its migration ledger', async (subtest) => {
    const appBinding = 'PRIVATE_TRIAL_APP_DB';
    const appRole = 'nntune_trial_app';
    const appOid = Number(process.env.TRIAL_APP_ROLE_OID);
    const probe = () => dispatch(identityRequest(), {
      ...identityEnv('app'),
      BUILD_SHA: sha,
      PRIVATE_TRIAL_IDENTITY_VERSION: { id: version },
      [appBinding]: new Hyperdrive(database, appRole, subtest),
    });
    const response = await probe();
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      build_sha: sha, version_id: version,
      rows: [[appBinding, {
        identity: [database, databaseOid, appRole, appOid, appRole, appOid],
        ledger: [['0001_app_fixture.sql', 'a'.repeat(64)]],
      }]],
    });

    // The socket fixture has already verified the GitHub-hosted disposable database.
    const changeLedgerGrant = (sql) => execFileSync('psql', [
      '-XqAtw', '-h', '127.0.0.1', '-p', '5432', '-U', 'postgres', '-d', database,
      '-v', 'ON_ERROR_STOP=1', '-c', sql,
    ], { env: { PATH: process.env.PATH, PGPASSWORD: 'ci-throwaway' }, timeout: 5_000 });
    changeLedgerGrant('GRANT INSERT (file) ON public.schema_migrations TO nntune_trial_app');
    try {
      const refused = await probe();
      assert.equal(refused.status, 503);
      const { diagnostic } = await refused.json();
      assert.equal(diagnostic.binding, appBinding);
      assert.equal(diagnostic.phase, 'identity_query');
    } finally {
      changeLedgerGrant('REVOKE INSERT (file) ON public.schema_migrations FROM nntune_trial_app');
    }
  });
});
