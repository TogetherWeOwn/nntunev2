import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import maintenance from './release-worker.mjs';
import { release, verifyResponse } from './release.mjs';

const seed = readFileSync(new URL('./worker.mjs', import.meta.url));
const code = Buffer.from('export default { fetch: () => new Response() };');
const id = (n) => '00000000-0000-0000-0000-' + String(n).padStart(12, '0');
const worker = 'a'.repeat(32);
const sha = 'b'.repeat(40);
const env = { CLOUDFLARE_ACCOUNT_ID: 'c'.repeat(32), DEPLOY_SHA: sha, WORKER_ID: worker };
const allocation = (version_id) => [{ version_id, percentage: 100 }];
const deployment = (n, version, annotations) =>
  ({ id: id(n), created_on: new Date(n * 1000).toISOString(), versions: allocation(version), annotations });

function fixture(t, mode, outcome) {
  const staging = mode === 'staging';
  const pins = { ...env, BASE_DEPLOYMENT: id(1), LIVE_DEPLOYMENT: id(2),
    STAGED_MODULE: createHash('sha256').update(code).digest('hex') };
  const rows = [deployment(1, id(10))];
  const state = { name: staging ? 'nntune-maintenance-staging' : 'nntune-web', id: worker,
    references: { domains: [] }, subdomain: { enabled: staging, previews_enabled: false } };
  const access = t.mock.method(globalThis, 'fetch', () => new Response(null, { status: 403 }));
  let uploaded;
  const api = async (path, method, data) => {
    if (path.endsWith('/subdomain')) return { result: { subdomain: 'fixture' } };
    if (path.includes('/workers/workers?')) return { result: [state] };
    if (path.endsWith(worker)) return { result: state };
    if (path.endsWith('/versions?deploy=false') && method === 'POST') {
      if (!staging) assert.equal(access.mock.callCount(), 1);
      uploaded = { id: id(11), ...data };
      return { result: uploaded };
    }
    if (path.endsWith(id(11) + '?include=modules')) {
      return { result: outcome === 'wrong module' ? { ...uploaded, modules: [] } : uploaded };
    }
    if (path.endsWith(id(10) + '?include=modules')) {
      return { result: { id: id(10), bindings: [], main_module: 'worker.mjs',
        modules: [{ name: 'worker.mjs', content_base64: seed.toString('base64') }] } };
    }
    assert.ok(path.endsWith('/deployments'));
    if (method !== 'POST') return { result: { deployments: rows } };
    rows.unshift(deployment(rows.length + 1, data.versions[0].version_id, data.annotations));
    throw new Error('simulated lost acknowledgement');
  };
  const probe = async (_origin, styled) => {
    if (styled && outcome === 'probe fails') throw new Error('simulated failed HTML probe');
  };
  return { pins, rows, access, run: (phase = mode, bytes = code) => release(phase, pins, bytes, api, probe) };
}

const cases = [
  ['staging', 'pass', 3], ['staging', 'wrong module', 1, /module or bindings differ/],
  ['deploy', 'pass', 2], ['deploy', 'probe fails', 3, /prior allocation was restored/],
  ['deploy', 'stale baseline', 1, /baseline moved/], ['deploy', 'wrong staged hash', 1, /invalid maintenance release pins/i],
  ['deploy', 'seed', 1, /invalid maintenance release pins/i], ['deploy', 'public baseline', 1, /anonymous access/i],
];
for (const [phase, outcome, deploymentCount, refusal] of cases) {
  test(`${phase} handles ${outcome}`, async (t) => {
    const { pins, rows, access, run } = fixture(t, phase, outcome);
    if (outcome === 'stale baseline') pins.BASE_DEPLOYMENT = id(99);
    if (outcome === 'wrong staged hash') pins.STAGED_MODULE = 'f'.repeat(64);
    if (outcome === 'public baseline') access.mock.mockImplementation(() => new Response(null, { status: 200 }));
    const result = run(phase, outcome === 'seed' ? seed : code);
    if (refusal) await assert.rejects(result, refusal);
    else assert.equal((await result).version, id(11));
    assert.deepEqual(rows[0].versions, allocation(id(deploymentCount === 2 ? 11 : 10)));
    assert.equal(rows.length, deploymentCount);
  });
}

for (const condition of ['exact pins', 'foreign active', 'foreign prior', 'wrong marker']) {
  test(`production rollback checks ${condition}`, async (t) => {
    const { pins, rows, run } = fixture(t, 'deploy');
    await run();
    if (condition === 'foreign active') pins.LIVE_DEPLOYMENT = id(99);
    if (condition === 'foreign prior') pins.BASE_DEPLOYMENT = id(99);
    if (condition === 'wrong marker') rows[0].annotations = {};
    if (condition === 'exact pins') assert.equal((await run('rollback')).version, id(10));
    else await assert.rejects(run('rollback'), /rollback source differs/);
    assert.deepEqual(rows[0].versions, allocation(id(condition === 'exact pins' ? 10 : 11)));
  });
}

test('styled maintenance requires both negotiated response contracts', async () => {
  const request = async (url, options) => maintenance.fetch(new Request(url, options));
  await verifyResponse('https://fixture.invalid', true, {}, request);
  const missingVary = async (url, options) => {
    const response = await request(url, options);
    response.headers.delete('vary');
    return response;
  };
  await assert.rejects(verifyResponse('https://fixture.invalid', true, {}, missingVary), /response headers differ/);
});

test('maintenance HTML requires an explicit acceptable media type', async () => {
  const cases = [
    [undefined, 'text/plain'],
    ['*/*', 'text/plain'],
    ['text/html;q=0, */*;q=1', 'text/plain'],
    ['text/html-extra', 'text/plain'],
    ['TEXT/HTML;Q=0.8, */*;q=0.1', 'text/html'],
  ];
  for (const [accept, type] of cases) {
    const headers = accept === undefined ? {} : { accept };
    const response = maintenance.fetch(new Request('https://fixture.invalid/', { headers }));
    assert.equal(response.headers.get('content-type'), `${type}; charset=utf-8`, accept);
    if (type === 'text/plain') assert.equal(await response.text(), 'NNTune is temporarily unavailable.\n');
  }
});
