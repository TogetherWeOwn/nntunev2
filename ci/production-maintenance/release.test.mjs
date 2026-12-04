import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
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

for (const outcome of ['pass', 'probe fails', 'wrong module']) {
  test(`staging verifies bytes and restores the baseline when ${outcome}`, async () => {
    const rows = [deployment(1, id(10))];
    const state = { name: 'nntune-maintenance-staging', id: worker, references: { domains: [] },
      subdomain: { enabled: true, previews_enabled: false } };
    let uploaded;
    const api = async (path, method, data) => {
      if (path.endsWith('/subdomain')) return { result: { subdomain: 'fixture' } };
      if (path.includes('/workers/workers?')) return { result: [state] };
      if (path.endsWith(worker)) return { result: state };
      if (path.endsWith('/versions?deploy=false') && method === 'POST') {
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
    const run = release('staging', env, code, api, async (_origin, styled) => {
      if (styled && outcome === 'probe fails') throw new Error('simulated failed HTML probe');
    });
    if (outcome === 'pass') assert.equal((await run).version, id(11));
    else await assert.rejects(run, outcome === 'wrong module' ? /module or bindings differ/ : /prior allocation was restored/);
    assert.deepEqual(rows[0].versions, allocation(id(10)));
    assert.equal(rows.length, outcome === 'wrong module' ? 1 : 3);
  });
}

test('styled maintenance requires both negotiated response contracts', async () => {
  const request = async (_url, options) => {
    const html = options.headers.accept === 'text/html';
    return new Response(html ? '<h1>NNTune is temporarily unavailable.</h1>' : 'NNTune is temporarily unavailable.\n',
      { status: 503, headers: { 'cache-control': 'no-store', 'x-robots-tag': 'noindex',
        'content-type': html ? 'text/html; charset=utf-8' : 'text/plain; charset=utf-8', vary: 'Accept' } });
  };
  await verifyResponse('https://fixture.invalid', true, {}, request);
  await assert.rejects(verifyResponse('https://fixture.invalid', true, {}, async (...args) => {
    const response = await request(...args);
    response.headers.delete('vary');
    return response;
  }), /response headers differ/);
});
