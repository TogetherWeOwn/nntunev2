import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { recoverSmokePair, runSmokePair } from './production-private-smoke.mjs';
import { publishProductionCompanion, waitForSmokeApiVersion } from './production-smoke-measure.mjs';

const id = value => `${value.repeat(8)}-1111-4111-8111-111111111111`;
const account = '1'.repeat(32);
const sha = '2'.repeat(40);
const scope = '3'.repeat(32);
const apiVersion = id('a'), streamVersion = id('b');
const apiBase = id('c'), streamBase = id('d');
const companionApiVersion = id('e');
const plain = (name, text) => ({ name, text, type: 'plain_text' });
const secret = name => ({ name, type: 'secret_text' });
const service = (name, value) => ({ name, service: value, type: 'service' });

function provider(initial = {}, past = {}) {
  const api = 'nntune-api', stream = 'nntune-stream';
  const live = { [api]: apiBase, [stream]: streamBase, ...initial };
  const changes = [];
  const off = [plain('PRIVATE_PLAYBACK_ENABLED', 'false'), plain('BUILD_SHA', sha)];
  const arm = [plain('PRIVATE_PLAYBACK_ENABLED', 'true'), plain('ENVIRONMENT', 'production'),
    secret('PRIVATE_PRODUCTION_SMOKE_EXPIRES_AT'), plain('PRIVATE_PLAYBACK_S3_BUCKET', 'nntune-prod-smoke'),
    plain('PRIVATE_PRODUCTION_SMOKE_SCOPE', scope), plain('BUILD_SHA', sha)];
  const dbBindings = ['APP', 'UPLOAD', 'AUTH', 'PUBLISH', 'ENROLL'].flatMap((name, index) => {
    const binding = `PRIVATE_TRIAL_${name}_DB`;
    return [secret(binding + '_ROLE'), { name: binding, type: 'hyperdrive', id: String(index).repeat(32) }];
  });
  const apiArm = [...arm, service('STREAM', stream), plain('INVITES_REQUIRED', 'true'),
    plain('PRIVATE_TRIAL_UPLOAD_ENABLED', 'true'), secret('PRIVATE_TRIAL_UPLOAD_TARGET'), secret('PRIVATE_LISTENING_COHORT'),
    ...dbBindings];
  const bindings = {
    [apiBase]: off, [streamBase]: off,
    [apiVersion]: apiArm,
    [companionApiVersion]: [...apiArm, plain('PRIVATE_TRIAL_COMPANION_UPLOAD', 'true')],
    [streamVersion]: [...arm, service('API', api), plain('PRIVATE_PLAYBACK_READ_OBSERVATION', 'synthetic')],
  };
  let serial = 0;
  const deployment = (...versions) => ({
    id: `${(serial += 1).toString(16).padStart(8, '0')}-2222-4222-8222-222222222222`, strategy: 'percentage',
    versions: versions.map(version_id => ({ version_id, percentage: 100 / versions.length })),
  });
  const history = Object.fromEntries([api, stream].map(name =>
    [name, [deployment(live[name]), ...(past[name] ?? []).map(versions => deployment(...versions))]]));
  const retired = new Set();
  const removed = [];
  return { bindings, changes, history, removed, retired, mock: async (path, method, body) => {
    if (path.includes('/workers/workers?')) return { result: [{ name: api, id: account }, { name: stream, id: account }] };
    if (path.includes('/workers/workers/')) {
      const version = path.split('/').at(-1);
      if (method === 'DELETE') {
        // Mirror Cloudflare's 409 (code 10339) while any deployment still references the version.
        if (Object.values(history).flat().some(row => row.versions.some(entry => entry.version_id === version))) {
          throw new Error('Cloudflare Worker version retirement refused');
        }
        retired.add(version);
        removed.push(version);
      }
      return retired.has(version) ? null : { result: { id: version } };
    }
    const [endpoint, query] = path.split('?');
    const [, name, resource, version] = endpoint.match(/\/scripts\/([^/]+)\/([^/]+)(?:\/([^/]+))?$/);
    if (resource === 'subdomain') return { result: { enabled: false, previews_enabled: false } };
    if (resource === 'versions') return { result: { id: version, resources: { bindings: bindings[version] } } };
    if (resource === 'deployments' && version) {
      const index = history[name].findIndex(row => row.id === version);
      if (method !== 'DELETE') return index < 0 ? null : { result: history[name][index] };
      assert.ok(index > 0, 'only a past deployment may be deleted');
      removed.push(...history[name].splice(index, 1));
      return { result: null };
    }
    if (method === 'POST') {
      const target = body.versions[0].version_id;
      const restoringBaseline = target === apiBase || target === streamBase;
      assert.equal(query, restoringBaseline ? 'force=true' : undefined);
      live[name] = target;
      changes.push(live[name]);
      history[name].unshift(deployment(target));
      return { result: history[name][0] };
    }
    const page = Number(new URLSearchParams(query).get('page'));
    if (!page) return { result: { deployments: history[name] } };
    // Two rows per page, so seeded past deployments land beyond the first page.
    return { result: { deployments: history[name].slice(page * 2 - 2, page * 2) },
      result_info: { page, total_pages: Math.ceil(history[name].length / 2) } };
  } };
}

test('recovery crosses rotated secrets only to restore the pinned resting builds', async () => {
  const plan = { account, sha, scope, apiVersion, companionApiVersion, streamVersion,
    apiBaseline: apiBase, streamBaseline: streamBase };
  const current = { 'nntune-api': companionApiVersion, 'nntune-stream': streamBase };
  const fixture = provider(current);
  await recoverSmokePair(fixture.mock, plan);
  assert.deepEqual(fixture.changes, [apiBase]);
  assert.deepEqual(fixture.retired, new Set([apiVersion, companionApiVersion, streamVersion]));

  const wrongBaseline = provider(current);
  wrongBaseline.bindings[apiBase] = wrongBaseline.bindings[companionApiVersion];
  await assert.rejects(recoverSmokePair(wrongBaseline.mock, plan), /Unconfirmed paired smoke disarm/);
  assert.deepEqual(wrongBaseline.changes, []);
  assert.equal(wrongBaseline.retired.size, 0);
});

test('arm retirement deletes each past deployment before its version, after a partial earlier retirement', async () => {
  const plan = { account, sha, scope, apiVersion, companionApiVersion, streamVersion,
    apiBaseline: apiBase, streamBaseline: streamBase };
  const fixture = provider({}, {
    'nntune-api': [[companionApiVersion], [companionApiVersion]], 'nntune-stream': [[streamVersion]],
  });
  fixture.retired.add(apiVersion);
  const [, first, later] = fixture.history['nntune-api'];
  const streamDeployment = fixture.history['nntune-stream'][1];
  await recoverSmokePair(fixture.mock, plan);
  assert.deepEqual(fixture.removed, [first, later, companionApiVersion, streamDeployment, streamVersion]);
  assert.deepEqual(fixture.history['nntune-api'].map(row => row.versions[0].version_id), [apiBase]);
  assert.deepEqual(fixture.changes, []);

  const shared = provider({}, { 'nntune-api': [[companionApiVersion, apiBase]] });
  await assert.rejects(recoverSmokePair(shared.mock, plan), /Smoke deployment is shared with another version/);
  assert.deepEqual(shared.removed, []);

  const duplicate = provider({}, { 'nntune-api': [[companionApiVersion]] });
  duplicate.history['nntune-api'][1].id = duplicate.history['nntune-api'][0].id;
  await assert.rejects(recoverSmokePair(duplicate.mock, plan), /Deployment history identity differs/);
  assert.deepEqual(duplicate.removed, []);

  const malformed = provider({}, { 'nntune-api': [[companionApiVersion], [streamVersion]] });
  delete malformed.history['nntune-api'][1].versions;
  await assert.rejects(recoverSmokePair(malformed.mock, plan), /Deployment history allocation differs/);
  assert.deepEqual(malformed.removed, []);

  // A partial allocation could conceal an arm reference in the missing share.
  const partial = provider({}, { 'nntune-stream': [[streamBase]] });
  partial.history['nntune-stream'][1].versions[0].percentage = 50;
  await assert.rejects(recoverSmokePair(partial.mock, plan), /Deployment history allocation differs/);
  assert.deepEqual(partial.removed, []);

  const listed = provider({}, { 'nntune-api': [[companionApiVersion]] });
  const unrelated = async (path, method, ...rest) => {
    const reply = await listed.mock(path, method, ...rest);
    return /\/deployments\/[^/?]+$/.test(path) && method !== 'DELETE'
      ? { result: { ...reply.result, versions: [{ version_id: apiBase, percentage: 100 }] } } : reply;
  };
  await assert.rejects(recoverSmokePair(unrelated, plan), /Smoke deployment readback differs/);
  assert.deepEqual(listed.removed, []);

  const unpaged = provider({}, { 'nntune-api': [[companionApiVersion]] });
  const single = async (path, ...rest) => {
    const reply = await unpaged.mock(path, ...rest);
    return path.includes('/deployments?page=') ? { result: reply.result } : reply;
  };
  await assert.rejects(recoverSmokePair(single, plan), /Deployment history page differs/);
  assert.deepEqual(unpaged.removed, []);

  // Page 1 claims three pages and page 2 claims two; the unread third page must not be skipped.
  const shrinking = provider({}, { 'nntune-api': Array.from({ length: 4 }, () => [companionApiVersion]) });
  const contradictory = async (path, ...rest) => {
    const reply = await shrinking.mock(path, ...rest);
    return path.endsWith('/deployments?page=2') ? { ...reply, result_info: { page: 2, total_pages: 2 } } : reply;
  };
  await assert.rejects(recoverSmokePair(contradictory, plan), /Deployment history page differs/);
  assert.deepEqual(shrinking.removed, []);

  const lingering = provider({}, { 'nntune-api': [[companionApiVersion]] });
  const [, stale] = lingering.history['nntune-api'];
  const hidden = async (path, method, ...rest) => {
    if (method === 'DELETE' && path.endsWith('/deployments/' + stale.id)) {
      lingering.history['nntune-api'].splice(1, 1);
      return { result: null };
    }
    const reply = await lingering.mock(path, method, ...rest);
    return reply === null && path.endsWith('/deployments/' + stale.id) ? { result: stale } : reply;
  };
  await assert.rejects(recoverSmokePair(hidden, plan), /Smoke deployment still exists/);
  assert.deepEqual(lingering.removed, [apiVersion]);
});

test('deployment retirement verifies exact absence after an unusable reply and a rerun completes', async () => {
  const plan = { account, sha, scope, apiVersion, companionApiVersion, streamVersion,
    apiBaseline: apiBase, streamBaseline: streamBase };
  for (const applied of [true, false]) {
    const fixture = provider({}, { 'nntune-stream': [[streamVersion]] });
    const [, stale] = fixture.history['nntune-stream'];
    const request = async (path, method, ...rest) => {
      if (method !== 'DELETE' || !path.endsWith('/deployments/' + stale.id)) return fixture.mock(path, method, ...rest);
      if (applied) await fixture.mock(path, method, ...rest);
      throw new Error('Unusable deployment retirement response');
    };
    if (applied) {
      await recoverSmokePair(request, plan);
      assert.deepEqual(fixture.removed, [apiVersion, companionApiVersion, stale, streamVersion]);
    } else {
      await assert.rejects(recoverSmokePair(request, plan), /Unusable deployment retirement response/);
      assert.deepEqual(fixture.removed, [apiVersion, companionApiVersion]);
      // The same plan rerun skips the absent arms and finishes the remaining deployment and version.
      await recoverSmokePair(fixture.mock, plan);
      assert.deepEqual(fixture.removed, [apiVersion, companionApiVersion, stale, streamVersion]);
    }
    assert.deepEqual(fixture.history['nntune-stream'].map(row => row.versions[0].version_id), [streamBase]);
    assert.deepEqual(fixture.retired, new Set([apiVersion, companionApiVersion, streamVersion]));
  }
});

test('arm retirement verifies absence after an unusable delete response', async () => {
  const plan = { account, sha, scope, apiVersion, companionApiVersion, streamVersion,
    apiBaseline: apiBase, streamBaseline: streamBase };
  for (const deleted of [true, false]) {
    const fixture = provider();
    const deletes = [];
    const request = async (path, method, ...options) => {
      if (method !== 'DELETE') return fixture.mock(path, method, ...options);
      const version = path.split('/').at(-1);
      deletes.push(version);
      if (deleted) await fixture.mock(path, method, ...options);
      throw new Error('Unusable retirement response');
    };
    if (deleted) {
      await recoverSmokePair(request, plan);
      assert.deepEqual(deletes, [apiVersion, companionApiVersion, streamVersion]);
      assert.deepEqual(fixture.retired, new Set(deletes));
    } else {
      await assert.rejects(recoverSmokePair(request, plan), /Unusable retirement response/);
      assert.deepEqual(deletes, [apiVersion]);
      assert.equal(fixture.retired.size, 0);
    }
    assert.deepEqual(fixture.changes, []);
  }
});

test('paired smoke can restore the explicitly pinned older resting Stream build', async () => {
  const olderSha = '4'.repeat(40);
  const plan = { account, sha, scope, apiVersion, companionApiVersion, streamVersion,
    apiBaseline: apiBase, streamBaseline: streamBase, streamBaselineSha: olderSha };
  const fixture = provider();
  fixture.bindings[streamBase] = [plain('PRIVATE_PLAYBACK_ENABLED', 'false'), plain('BUILD_SHA', olderSha)];
  let cleaned = false;
  const smoke = {
    publishCompanion: async () => {},
    measure: async () => {},
    cleanup: async () => { cleaned = true; },
  };
  const signal = new AbortController().signal;
  await assert.rejects(runSmokePair(fixture.mock, { ...plan, streamBaselineSha: sha }, smoke, signal),
    /Synthetic arm or resting binding readback differs/);
  assert.deepEqual(fixture.changes, []);
  await runSmokePair(fixture.mock, plan, smoke, signal);
  assert.deepEqual(fixture.changes, [streamVersion, companionApiVersion, apiVersion, apiBase, streamBase]);
  assert.deepEqual(fixture.retired, new Set([apiVersion, companionApiVersion, streamVersion]));
  assert.equal(cleaned, true);
});

test('production smoke disarms API and Stream before cleanup on success, failure and cancellation', async () => {
  for (const result of ['success', 'failure', 'cancel', 'companion-failure']) {
    const { mock, changes, retired } = provider();
    const cancel = new AbortController();
    const armed = result === 'companion-failure' ? [streamVersion, companionApiVersion] :
      [streamVersion, companionApiVersion, apiVersion];
    const action = runSmokePair(mock, { account, sha, scope, apiVersion, companionApiVersion, streamVersion,
      apiBaseline: apiBase, streamBaseline: streamBase }, {
      publishCompanion: async () => {
        assert.deepEqual(changes, [streamVersion, companionApiVersion]);
        if (result === 'companion-failure') throw new Error('injected companion failure');
      },
      measure: async ({ signal }) => {
        assert.deepEqual(changes, armed);
        if (result === 'failure') throw new Error('injected smoke failure');
        if (result === 'cancel') cancel.abort();
        signal.throwIfAborted();
      },
      cleanup: async () => {
        assert.deepEqual(changes, [...armed, apiBase, streamBase]);
        assert.deepEqual(retired, new Set([apiVersion, companionApiVersion, streamVersion]));
      },
    }, cancel.signal);
    if (result === 'success') await action;
    else await assert.rejects(action, result === 'cancel' ? /aborted/ : /injected (smoke|companion) failure/);
  }
});

test('production smoke refuses a shared version pin or different companion database before allocation', async () => {
  const plan = { account, sha, scope, apiVersion, companionApiVersion, streamVersion,
    apiBaseline: apiBase, streamBaseline: streamBase };
  const callback = () => assert.fail('Unexpected smoke effect');
  const actions = { publishCompanion: callback, measure: callback, cleanup: callback };
  const signal = new AbortController().signal;
  const fixture = provider();
  await assert.rejects(runSmokePair(fixture.mock, { ...plan, companionApiVersion: apiBase }, actions, signal),
    /Invalid shared smoke rollback pins/);
  fixture.bindings[companionApiVersion] = fixture.bindings[companionApiVersion].map(binding =>
    binding.name === 'PRIVATE_TRIAL_UPLOAD_DB' ? { ...binding, id: 'f'.repeat(32) } : binding);
  await assert.rejects(runSmokePair(fixture.mock, plan, actions, signal),
    /Synthetic arm or resting binding readback differs/);
  assert.deepEqual(fixture.changes, []);
  assert.deepEqual(fixture.retired, new Set());
});

test('recovery after refused arming does not retire an unrelated inactive version', async () => {
  const fixture = provider();
  const foreign = id('f');
  fixture.bindings[foreign] = fixture.bindings[apiBase];
  const plan = { account, sha, scope, apiVersion, companionApiVersion: foreign, streamVersion,
    apiBaseline: apiBase, streamBaseline: streamBase };
  const callback = () => assert.fail('Unexpected smoke effect');
  await assert.rejects(runSmokePair(fixture.mock, plan, {
    publishCompanion: callback, measure: callback, cleanup: callback,
  }, new AbortController().signal), /Synthetic arm or resting binding readback differs/);
  await assert.rejects(recoverSmokePair(fixture.mock, plan), /Retirement target does not belong to this smoke/);
  assert.deepEqual(fixture.changes, []);
  assert.deepEqual(fixture.retired, new Set());
});

test('smoke readiness waits for the exact data-plane version before uploading', async t => {
  const env = { PRODUCTION_ACCESS_CLIENT_ID: 'dummy-id', PRODUCTION_ACCESS_CLIENT_SECRET: 'dummy-secret' };
  const observed = [apiBase, companionApiVersion];
  const request = t.mock.method(globalThis, 'fetch', async (url, options) => {
    assert.equal(url, 'https://nntune.com/healthz');
    assert.equal(options.method, 'GET');
    assert.equal(options.headers['x-nntune-smoke-scope'], scope);
    return new Response(null, { headers: { 'x-nntune-smoke-version': observed.shift() } });
  });
  await waitForSmokeApiVersion({ scope }, env, companionApiVersion, new AbortController().signal);
  assert.equal(request.mock.callCount(), 2);
  const stopped = new AbortController();
  stopped.abort();
  await assert.rejects(waitForSmokeApiVersion({ scope }, env, apiVersion, stopped.signal),
    /Exact smoke API data-plane version unavailable/);
  assert.equal(request.mock.callCount(), 2);
});

test('companion publication sends Tone B once and requires the reserved track and digest', async t => {
  const audio = readFileSync(new URL('../fixtures/synthetic-flac/private-staging/tone-b.flac', import.meta.url));
  const digest = createHash('sha256').update(audio).digest('hex');
  const plan = { companion: id('a'), ownerSession: 'synthetic-cookie' };
  const env = { PRODUCTION_ACCESS_CLIENT_ID: 'dummy-id', PRODUCTION_ACCESS_CLIENT_SECRET: 'dummy-secret' };
  for (const result of [{ trackId: plan.companion, sha256: digest },
    { trackId: id('b'), sha256: digest }, { trackId: plan.companion, sha256: '0'.repeat(64) }]) {
    const fetch = t.mock.method(globalThis, 'fetch', async (url, request) => {
      assert.equal(url, 'https://nntune.com/v1/admin/private-trial/upload');
      assert.equal(request.method, 'POST');
      assert.equal(request.redirect, 'manual');
      assert.deepEqual(request.body, audio);
      assert.equal(request.headers.Cookie, '__Host-nntune-session=synthetic-cookie');
      return Response.json(result);
    });
    const action = publishProductionCompanion(plan, env, new AbortController().signal);
    if (result.trackId === plan.companion && result.sha256 === digest) await action;
    else await assert.rejects(action, /Synthetic companion publication differs/);
    assert.equal(fetch.mock.callCount(), 1);
    fetch.mock.restore();
  }
});
