import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { assertSmokeWindow, firstLaunch, verifyLiveApi } from './production-first-launch.mjs';
import { cloudflare, listing } from './production-first-launch-provider.mjs';
import { openPublicEdge } from './production-public-edge.mjs';

const id = kind => kind.repeat(32);
const version = 'a1111111-1111-1111-1111-111111111111';
const deployment = 'b1111111-1111-1111-1111-111111111111';
const sha = 'a'.repeat(40);
const env = {
  DEPLOY_SHA: sha, ACCEPTED_SHA: sha, ACCEPTED_MODE: 'cutover', MIGRATED_SHA: sha,
  DOMAIN: 'nntune.com', GITHUB_RUN_ATTEMPT: '1', CLOUDFLARE_ACCOUNT_ID: id('a'),
  PRODUCTION_ZONE_ID: id('b'), WORKER_ID: id('c'), PRODUCTION_API_HYPERDRIVE_ID: id('d'),
  PRODUCTION_DB_HOST: 'launch.postgres.psdb.cloud', PRODUCTION_DB_RUNTIME_LOGIN: 'runtime.branch',
  PRODUCTION_DB_CA_CERTIFICATE_ID: version,
  PRODUCTION_INVITES_REQUIRED: 'true', PRODUCTION_MAINTENANCE_VERSION: version, PRODUCTION_MAINTENANCE_SHA: 'b'.repeat(40),
  PRODUCTION_MAINTENANCE_DEPLOYMENT: deployment, PRODUCTION_ACCESS_OWNER_EMAIL: 'owner@example.test',
  PRODUCTION_ACCESS_OTP_ID: version, PRODUCTION_ACCESS_SERVICE_TOKEN_ID: deployment,
  PRODUCTION_ACCESS_CLIENT_ID: 'dummy-id', PRODUCTION_ACCESS_CLIENT_SECRET: 'dummy-secret',
};
const plain = (name, text) => ({ name, type: 'plain_text', text });

test('Worker and custom-domain inventories accept explicit null errors only on successful list GETs', async () => {
  const path = `/accounts/${id('a')}/workers/workers`;
  const domains = `/accounts/${id('a')}/workers/domains`;
  const pages = [];
  const api = cloudflare('fixture-only', async input => {
    const page = Number(new URL(input).searchParams.get('page'));
    pages.push(page);
    const result = Array.from({ length: page === 1 ? 50 : 2 }, (_, index) => (page - 1) * 50 + index);
    return Response.json({ success: true, errors: null, result, result_info: { page, total_count: 52 } });
  });
  assert.deepEqual(await listing(api, path), Array.from({ length: 52 }, (_, index) => index));
  assert.deepEqual(pages, [1, 2]);
  const domainApi = cloudflare('fixture-only', async () => Response.json({
    success: true, errors: null, result: [{ hostname: 'other.example.test' }],
    result_info: { page: 1, total_count: 1 },
  }));
  assert.deepEqual(await listing(domainApi, domains), [{ hostname: 'other.example.test' }]);
  for (const [endpoint, method, envelope] of [
    [path, 'GET', { success: false, errors: null }],
    [path, 'GET', { success: true }],
    [path, 'GET', { success: true, errors: [{ code: 1 }] }],
    [path, 'POST', { success: true, errors: null }],
    [path + '/' + id('b'), 'GET', { success: true, errors: null }],
    [path.replace('/workers/workers', '/workers/scripts/nntune-web/deployments'), 'GET', { success: true, errors: null }],
    [domains, 'POST', { success: true, errors: null }],
    [domains + '/' + id('b'), 'GET', { success: true, errors: null }],
    [domains, 'GET', { success: false, errors: null }],
    [domains, 'GET', { success: true, errors: [{ code: 1 }] }],
  ]) {
    const refused = cloudflare('fixture-only', async () => Response.json({ result: [], ...envelope }));
    await assert.rejects(refused(endpoint, method), /Cloudflare result unavailable/);
  }
});

function provider({ database = 'nntunev2_production', module = true, apiSha = sha, references = { domains: [] },
  apiPresent = true, maintenanceBindings = [], dnsPages = 1 } = {}) {
  const routes = [], records = [], apps = [], policies = [], writes = [], dnsReads = [];
  let count = 0;
  return { writes, routes, records, apps, policies, dnsReads, api: async (url, method = 'GET', body) => {
    const path = url.split('?')[0];
    const reply = result => ({ result });
    if (method !== 'GET') writes.push([method, path]);
    if (path === '/zones/' + env.PRODUCTION_ZONE_ID) {
      return reply({ id: env.PRODUCTION_ZONE_ID, name: env.DOMAIN, status: 'active', account: { id: env.CLOUDFLARE_ACCOUNT_ID } });
    }
    if (path.includes('/hyperdrive/')) return reply({
      id: env.PRODUCTION_API_HYPERDRIVE_ID, caching: { disabled: true }, origin: {
        database, host: env.PRODUCTION_DB_HOST, user: env.PRODUCTION_DB_RUNTIME_LOGIN, port: 5432, scheme: 'postgres',
      },
      mtls: { sslmode: 'verify-full', ca_certificate_id: env.PRODUCTION_DB_CA_CERTIFICATE_ID },
    });
    if (path.endsWith('/deployments')) return reply({ deployments: [{
      id: deployment, strategy: 'percentage', versions: [{ version_id: version, percentage: 100 }],
    }] });
    if (path.endsWith('/subdomain')) return reply({ enabled: false, previews_enabled: false });
    if (path.endsWith('/scripts/nntune-api/settings') && !apiPresent) return null;
    if (path.endsWith('/settings')) return reply({ observability: { redact_query_string: true } });
    if (path.includes('/scripts/nntune-api/versions/')) return reply({ id: version, resources: { bindings: [
      plain('BUILD_SHA', apiSha), plain('RP_ID', env.DOMAIN), plain('RP_ORIGIN', 'https://' + env.DOMAIN),
      plain('INVITES_REQUIRED', 'true'), plain('PRIVATE_PLAYBACK_ENABLED', 'false'),
      plain('HYPERDRIVE_CACHING_DISABLED', '1'), { name: 'HYPERDRIVE', type: 'hyperdrive', id: env.PRODUCTION_API_HYPERDRIVE_ID },
    ] } });
    if (path.includes('/scripts/nntune-web/versions/')) return reply({ id: version, resources: { bindings: maintenanceBindings } });
    if (path.includes('/workers/workers/') && path.includes('/versions/')) return reply({
      id: version, annotations: { 'workers/tag': env.PRODUCTION_MAINTENANCE_SHA }, main_module: 'worker.mjs',
      modules: [{ name: 'worker.mjs', content_base64: module ?
        readFileSync(new URL('./production-maintenance/worker.mjs', import.meta.url)).toString('base64') : 'wrong' }],
    });
    if (path.endsWith('/workers/domains')) return reply([]);
    if (path.endsWith('/workers/workers')) return reply([{ name: 'nntune-api', references }]);
    if (path === `/zones/${env.PRODUCTION_ZONE_ID}/access/apps`) return reply([]);
    if (method === 'GET' && path.endsWith('/access/apps/' + version)) return reply(apps[0]);
    if (path.endsWith('/dns_records') && method === 'GET') {
      const params = new URLSearchParams(url.split('?')[1]);
      dnsReads.push(params.get('name.exact'));
      const page = Number(params.get('page') ?? 1);
      const filter = params.get('name.exact');
      const rows = page === 1 ? records.filter(record => !filter || record.name === filter) : [];
      return { result: rows, result_info: { page, count: rows.length, total_pages: dnsPages,
        total_count: records.length ? records.length + 1 : 0 } };
    }
    const list = path.includes('/policies') ? policies : path.includes('/access/apps') ? apps :
      path.includes('/workers/routes') ? routes : records;
    if (method === 'GET') return reply(list === policies ? policies.map(policy => ({ ...policy, reusable: false })) : [...list]);
    if (method === 'DELETE') {
      const row = list.findIndex(value => path.endsWith('/' + value.id));
      assert.ok(row >= 0);
      return reply(list.splice(row, 1)[0]);
    }
    const row = { ...body, id: list === apps ? version : (++count).toString(16).padStart(32, '0') };
    if (list === policies) row.id = `f1111111-1111-1111-1111-${row.id.slice(-12)}`;
    list.push(row);
    return reply(row);
  } };
}

test('a successor can replace the approved private API only before exposure', async () => {
  const apiSha = 'c'.repeat(40);
  const state = provider({ apiSha });
  const approval = { ...env, ACCEPTED_MODE: 'api', PRODUCTION_REPLACED_API_SHA: apiSha };
  assert.deepEqual(await firstLaunch('api-preflight', approval, state), { deploy: true });
  await assert.rejects(firstLaunch('api-preflight', { ...approval, PRODUCTION_REPLACED_API_SHA: '' }, state), /candidate/);
  await assert.rejects(firstLaunch('api-preflight', approval, provider({ apiSha, references: { domains: [{}] } })), /exposure/);
  state.routes.push({ pattern: 'api.nntune.com/*', script: 'nntune-api' });
  await assert.rejects(firstLaunch('api-preflight', approval, state), /route or domain/);
});

test('a qualified successor requires the exact unrouted API predecessor', async () => {
  const apiSha = 'c'.repeat(40);
  const state = provider({ apiSha });
  const approval = { ...env, ACCEPTED_MODE: 'api', QUALIFY_FIRST_LAUNCH: 'true',
    PRODUCTION_REPLACED_API_SHA: apiSha, PRODUCTION_REPLACED_API_DEPLOYMENT: deployment,
    PRODUCTION_REPLACED_API_VERSION: version };
  assert.deepEqual(await firstLaunch('api-preflight', approval, state), { deploy: true });
  await assert.rejects(firstLaunch('api-preflight', {
    ...approval, PRODUCTION_REPLACED_API_DEPLOYMENT: '',
  }, state), /approval is incomplete/);
  for (const pin of ['PRODUCTION_REPLACED_API_DEPLOYMENT', 'PRODUCTION_REPLACED_API_VERSION']) {
    await assert.rejects(firstLaunch('api-preflight', {
      ...approval, [pin]: 'd1111111-1111-1111-1111-111111111111',
    }, state), /differs from the approved unrouted predecessor/);
  }
  await assert.rejects(firstLaunch('api-preflight', approval, provider()), /differs from the approved unrouted predecessor/);
  await assert.rejects(firstLaunch('api-preflight', approval, provider({ apiPresent: false })), /predecessor is missing/);
  await assert.rejects(firstLaunch('api-preflight', approval, provider({ apiSha, references: { domains: [{}] } })), /exposure/);
  assert.deepEqual(state.writes, []);
});
for (const [label, overrides, fixture, diagnostic] of [
  ['wrong SHA', { ACCEPTED_SHA: 'b'.repeat(40) }, {}, /Wrong accepted candidate/],
  ['wrong database', {}, { database: 'postgres' }, /Hyperdrive database/],
  ['missing Access credential', { PRODUCTION_ACCESS_CLIENT_SECRET: '' }, {}, /Missing or invalid production Access/],
  ['bad rollback target', {}, { module: false }, /maintenance rollback target/],
  ['nonempty maintenance inventory', {}, { maintenanceBindings: [{ type: 'secret_text' }] }, /maintenance rollback target/],
]) {
  test(label + ' refuses before any provider mutation', async () => {
    const state = provider(fixture);
    await assert.rejects(firstLaunch('cutover', { ...env, ...overrides }, state), diagnostic);
    assert.deepEqual(state.writes, []);
  });
}

test('cutover reads back exact apex and refuses recovery with different IDs', async (t) => {
  const state = provider();
  const anonymous = [];
  t.mock.method(globalThis, 'fetch', (input, { headers, redirect }) => {
    const url = new URL(input);
    assert.deepEqual([url.origin, redirect], ['https://nntune.com', 'manual']);
    if (!headers) {
      anonymous.push(url.pathname);
      return Response.redirect('https://team.cloudflareaccess.com/cdn-cgi/access/login/nntune.com');
    }
    return url.pathname === '/healthz' ? Response.json({ ok: true, build_sha: sha }) :
      new Response(null, { status: 503, headers: { 'cache-control': 'no-store', 'x-robots-tag': 'noindex' } });
  });
  const result = await firstLaunch('cutover', env, state);
  assert.deepEqual(state.dnsReads, [env.DOMAIN, env.DOMAIN, env.DOMAIN]);
  assert.deepEqual(anonymous, ['/api/build', '/healthz', '/api/library', '/v1/']);
  assert.equal(state.routes.length, 4);
  const cutoverWrites = state.writes.length;
  await assertSmokeWindow(state.api, env, env.CLOUDFLARE_ACCOUNT_ID);
  assert.equal(state.writes.length, cutoverWrites);
  const recovery = { ...env, ACCEPTED_MODE: 'recover-edge', PRODUCTION_EDGE_RECOVERY:
    JSON.stringify({ sha, zone: env.PRODUCTION_ZONE_ID, ...result }) };
  const writes = state.writes.length;
  await assert.rejects(firstLaunch('recover-edge', { ...recovery,
    PRODUCTION_EDGE_RECOVERY: JSON.stringify({ sha, zone: env.PRODUCTION_ZONE_ID, dns_id: null, route_ids: [] }),
  }, state), /recovery identity/);
  assert.equal(state.writes.length, writes);
  await firstLaunch('recover-edge', recovery, state);
  assert.equal(state.routes.length + state.records.length, 0);
  assert.equal(state.apps.length, 1);
  await assert.rejects(assertSmokeWindow(state.api, env, env.CLOUDFLARE_ACCOUNT_ID), /DNS or route state/);
});

test('cutover rejects an incomplete exact apex DNS inventory before mutation', async () => {
  const state = provider({ dnsPages: 2 });
  await assert.rejects(firstLaunch('cutover', env, state), /Incomplete or mismatched apex DNS inventory/);
  assert.deepEqual(state.writes, []);
});

test('failed authenticated smoke withdraws DNS before routes and retains Access', async () => {
  const state = provider();
  await assert.rejects(firstLaunch('cutover', env, { ...state, smoke: async () => { throw new Error('injected'); } }),
    /DNS and routes were withdrawn/);
  const deletes = state.writes.filter(([method]) => method === 'DELETE');
  assert.match(deletes[0][1], /dns_records/);
  assert.equal(state.routes.length + state.records.length, 0);
  assert.equal(state.apps.length, 1);
});

test('Web upload follows the live API and migration gate', () => {
  const workflow = readFileSync(new URL('../.github/workflows/deploy-production.yml', import.meta.url), 'utf8');
  const gate = workflow.indexOf('await verifyLiveApi(process.env);');
  const upload = workflow.indexOf('name: Upload reviewed production version');
  assert.ok(gate >= 0 && upload > gate);
  assert.match(workflow.slice(0, gate), /MIGRATED_SHA: \$\{\{ vars\.PRODUCTION_MIGRATED_SHA \}\}/);
});

test('Web promotion requires the candidate migration and authenticated API build', async () => {
  const health = build_sha => async () => Response.json({ ok: true, build_sha });
  await verifyLiveApi(env, health(sha));
  await assert.rejects(verifyLiveApi(env, health('c'.repeat(40))), /different build/);
  await assert.rejects(verifyLiveApi({ ...env, MIGRATED_SHA: '' }, health(sha)), /migration pin/);
});

test('public cutover verifies before writing and rolls back a failed acceptance', async () => {
  const state = provider();
  await firstLaunch('cutover', env, { ...state, smoke: async () => {} });
  const isPublic = () => state.policies.some(row => row.decision === 'bypass');
  const gate = async ({ headers } = {}) => assert.equal(Boolean(headers), !isPublic());
  const options = { edge: state.api, worker: state.api, member: gate, invite: gate, wait: async () => {},
    requireWall: async () => assert.ok(!isPublic()), publicWeb: async () => 0, homes: async () => assert.ok(isPublic()) };
  const before = state.writes.length;
  await assert.rejects(openPublicEdge(env, { ...options, invite: async () => { throw new Error('invite gate'); } }), /invite gate/);
  assert.equal(state.writes.length, before);
  await assert.rejects(openPublicEdge(env, { ...options, homes: async () => { throw new Error('public failure'); } }),
    /prior Access app and www state were restored/);
  assert.ok(!isPublic());
  assert.ok([...state.records, ...state.routes].every(row => !(row.name ?? row.pattern).startsWith('www.')));
  const zone = `/zones/${env.PRODUCTION_ZONE_ID}`;
  const { result: wildcard } = await state.api(zone + '/workers/routes', 'POST', { pattern: '*.nntune.com/login*' });
  await assert.rejects(openPublicEdge(env, options), /Unexpected production www state/);
  await state.api(zone + '/workers/routes/' + wildcard.id, 'DELETE');
  await state.api(zone + '/workers/routes', 'POST', { pattern: 'www.nntune.com/*', script: 'nntune-web' });
  await openPublicEdge(env, options);
  assert.ok(isPublic());
  assert.ok(state.records.some(row => row.name === 'www.nntune.com'));
  const after = state.writes.length;
  await openPublicEdge(env, options);
  assert.equal(state.writes.length, after);
  const interrupted = (path, method, data) => {
    if (path.startsWith(zone + '/dns_records/') && method === 'DELETE') throw new Error('injected stop');
    return state.api(path, method, data);
  };
  const restore = { ...options, restore: true };
  const accepted = { ...env, ACCEPTED_SHA: sha };
  await assert.rejects(openPublicEdge(accepted, { ...restore, edge: interrupted }), /injected stop/);
  await openPublicEdge(accepted, restore);
  assert.equal(state.apps.length, 1);
  assert.equal(state.policies.length, 2);
  assert.ok([...state.records, ...state.routes].every(row => !(row.name ?? row.pattern).startsWith('www.')));
});
