import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { setTimeout as delay } from 'node:timers/promises';
import { productionSmokeAccess, verifyProductionAccessDenial } from '../bin/smoke.mjs';
import { bindingFreeVersion } from './production-maintenance/seed.mjs';
import {
  API, DOMAIN, HEX, SHA, UUID, checkApi, checkHyperdrive, cloudflare, listing,
  provisionHyperdrive, requireMatch, serving,
} from './production-first-launch-provider.mjs';

const WEB = 'nntune-web';
const APP = 'NNTune personal production';
const maintenance = readFileSync(new URL('./production-maintenance/worker.mjs', import.meta.url)).toString('base64');
const ROUTES = new Map([
  [DOMAIN + '/*', WEB], ...['/v1/*', '/healthz', '/api/library'].map(path => [DOMAIN + path, API]),
]);

function touchesApex(pattern) {
  requireMatch(typeof pattern === 'string', 'Cloudflare hostname inventory incomplete');
  const hostname = pattern.replace(/^https?:\/\//i, '').toLowerCase().split('/')[0];
  const glob = hostname.split('*').map(part => part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('.*');
  return new RegExp('^' + glob + '$').test(DOMAIN);
}

async function verifyMaintenanceModule(api, account, worker, live) {
  const { result } = await api(`/accounts/${account}/workers/workers/${worker}/versions/${live.version}?include=modules`);
  requireMatch(result.id === live.version &&
    await bindingFreeVersion(result, async () => (await api(`${live.path}/versions/${live.version}`)).result) &&
    result.main_module === 'worker.mjs' && result.modules?.length === 1 &&
    result.modules[0].name === 'worker.mjs' && result.modules[0].content_base64 === maintenance,
  'Protected maintenance rollback target differs');
  return result;
}

async function checkMaintenance(api, { account, worker }, env) {
  const live = await serving(api, account, WEB);
  const version = await verifyMaintenanceModule(api, account, worker, live);
  requireMatch(live.id === env.PRODUCTION_MAINTENANCE_DEPLOYMENT && live.version === env.PRODUCTION_MAINTENANCE_VERSION &&
    SHA.test(env.PRODUCTION_MAINTENANCE_SHA) && version.annotations?.['workers/tag'] === env.PRODUCTION_MAINTENANCE_SHA,
    'Protected maintenance rollback target differs');
}

async function verifyStagedMaintenance(env) {
  const account = env.CLOUDFLARE_ACCOUNT_ID;
  requireMatch(HEX.test(account), 'Missing staging Cloudflare account identity');
  const api = cloudflare(env.CLOUDFLARE_API_TOKEN);
  const name = 'nntune-maintenance-staging';
  const accountPath = `/accounts/${account}/workers`;
  const [{ result: namespace }, workers] = await Promise.all([
    api(accountPath + '/subdomain'), listing(api, accountPath + '/workers'),
  ]);
  const matches = workers.filter(worker => worker.name === name);
  requireMatch(/^[a-z0-9-]+$/.test(namespace?.subdomain) &&
    env.URL === `https://${name}.${namespace.subdomain}.workers.dev` &&
    matches.length === 1 && HEX.test(matches[0].id), 'Unconfirmed staging maintenance origin or Worker');
  const live = await serving(api, account, name, true);
  await verifyMaintenanceModule(api, account, matches[0].id, live);
  return createHash('sha256').update(Buffer.from(maintenance, 'base64')).digest('hex');
}

function edge(api, { zone, account }) {
  const routes = `/zones/${zone}/workers/routes`;
  const dns = `/zones/${zone}/dns_records`;
  const apps = `/accounts/${account}/access/apps`;
  const domains = `/accounts/${account}/workers/domains`;

  async function inventory() {
    const [{ result }, { result: records, result_info: info }, aliases] = await Promise.all([
      api(routes), api(dns + `?name.exact=${DOMAIN}&page=1&per_page=50`), listing(api, domains),
    ]);
    requireMatch(Array.isArray(records) && records.length <= 50 && info?.page === 1 &&
      info.total_pages === 1 && info.count === records.length && records.every(record => record?.name === DOMAIN),
    'Incomplete or mismatched apex DNS inventory');
    requireMatch(Array.isArray(result) && !aliases.some(row => touchesApex(row.hostname) || row.service === API) &&
      !result.some(row => row.script === API && ROUTES.get(row.pattern) !== API), 'Unexpected production API route or domain');
    return {
      routes: result.filter(row => touchesApex(row.pattern)),
      dns: records.filter(row => ['A', 'AAAA', 'CNAME'].includes(row.type)),
    };
  }

  async function privateAccess(env, create) {
    const email = env.PRODUCTION_ACCESS_OWNER_EMAIL;
    const otp = env.PRODUCTION_ACCESS_OTP_ID;
    const smoke = env.PRODUCTION_ACCESS_SERVICE_TOKEN_ID;
    requireMatch(/^[^\s@]+@[^\s@]+$/.test(email ?? '') && UUID.test(otp) && UUID.test(smoke), 'Access identity pins missing');
    const config = { type: 'self_hosted', name: APP, domain: DOMAIN, session_duration: '24h',
      allowed_idps: [otp], auto_redirect_to_identity: false };
    const owners = { name: 'Owner only', decision: 'allow', precedence: 1, include: [{ email: { email } }], exclude: [], require: [] };
    const service = { name: 'Production release smoke', decision: 'non_identity', precedence: 2,
      include: [{ service_token: { token_id: smoke } }], exclude: [], require: [] };
    const matches = (await listing(api, apps)).filter(app =>
      [app.domain, ...(app.self_hosted_domains ?? []), ...(app.destinations ?? []).map(item => item.uri)]
        .filter(Boolean).some(touchesApex));
    let [app] = matches;
    requireMatch(matches.length <= 1, 'Overlapping apex Access applications');
    if (!app && create) {
      app = (await api(apps, 'POST', config)).result;
      requireMatch(UUID.test(app?.id), 'New Access application identity unavailable');
      for (const policy of [owners, service]) await api(apps + '/' + app.id + '/policies', 'POST', policy);
    }
    requireMatch(UUID.test(app?.id) && app.name === APP, 'Protected apex Access application missing');
    const { result: readback } = await api(apps + '/' + app.id);
    requireMatch(readback?.domain === DOMAIN && readback.type === config.type &&
      readback.session_duration === config.session_duration && readback.allowed_idps?.length === 1 &&
      readback.allowed_idps[0] === otp && readback.auto_redirect_to_identity === false &&
      readback.options_preflight_bypass !== true && readback.cors_headers?.allow_all_origins !== true &&
      (readback.self_hosted_domains ?? []).every(host => host === DOMAIN) &&
      (readback.destinations ?? []).every(item => item.uri === DOMAIN), 'Apex Access scope differs');
    const policies = await listing(api, apps + '/' + app.id + '/policies');
    requireMatch(policies.length === 2, 'Apex Access policy count differs');
    for (const policy of [owners, service]) {
      const row = policies.find(item => item.precedence === policy.precedence);
      const actual = Object.fromEntries(Object.keys(policy).map(key => [key, row?.[key]]));
      try {
        assert.deepEqual(actual, policy);
      } catch {
        throw new Error('Apex Access owner or smoke policy differs');
      }
    }
  }

  function assertExpected(state, present = false) {
    requireMatch(state.routes.length === new Set(state.routes.map(row => row.pattern)).size &&
      state.routes.every(row => HEX.test(row.id) && ROUTES.get(row.pattern) === row.script) &&
      state.dns.length <= 1 && state.dns.every(row => HEX.test(row.id) && row.type === 'AAAA' &&
        row.name === DOMAIN && row.content === '100::' && row.proxied === true && row.ttl === 1) &&
      (!present || (state.routes.length === ROUTES.size && state.dns.length === 1)), 'Unexpected production DNS or route state');
  }

  function identity(state) {
    return { dns_id: state.dns[0]?.id ?? null, route_ids: state.routes.map(row => row.id).sort() };
  }

  async function withdraw(expected) {
    const state = await inventory();
    assertExpected(state);
    if (expected !== undefined) {
      requireMatch(expected.dns_id === identity(state).dns_id &&
        JSON.stringify(expected.route_ids) === JSON.stringify(identity(state).route_ids),
      'Edge recovery identity differs');
    }
    // Access remains in force. Remove the public address before deleting triggers.
    for (const record of state.dns) await api(dns + '/' + record.id, 'DELETE');
    for (const route of state.routes) await api(routes + '/' + route.id, 'DELETE');
    const after = await inventory();
    requireMatch(!after.dns.length && !after.routes.length, 'Production edge withdrawal not confirmed');
  }

  async function publish(smoke) {
    const before = await inventory();
    requireMatch(!before.routes.length && !before.dns.length, 'Apex must be empty before the first cutover');
    try {
      for (const [pattern, script] of ROUTES) await api(routes, 'POST', { pattern, script });
      await api(dns, 'POST', { type: 'AAAA', name: DOMAIN, content: '100::', ttl: 1, proxied: true });
      const state = await inventory();
      assertExpected(state, true);
      await smoke();
      return identity(state);
    } catch {
      await withdraw();
      throw new Error('Edge cutover refused and DNS and routes were withdrawn');
    }
  }
  return { inventory, privateAccess, publish, withdraw, assertExpected };
}

export async function assertSmokeWindow(api, env, account) {
  const { PRODUCTION_ZONE_ID: zone, WORKER_ID: worker } = env;
  requireMatch(HEX.test(zone) && HEX.test(worker), 'Missing smoke maintenance and edge pins');
  const { result } = await api('/zones/' + zone);
  requireMatch(result?.id === zone && result.name === DOMAIN && result.account?.id === account &&
    result.status === 'active', 'Production zone or account differs');
  const topology = edge(api, { zone, account });
  topology.assertExpected(await topology.inventory(), true);
  await topology.privateAccess(env, false);
  await checkMaintenance(api, { account, worker }, env);
  await verifyProductionAccessDenial('https://' + DOMAIN, '/v1/');
}

export async function verifyLiveApi(env, request = fetch) {
  const { DEPLOY_SHA: sha, MIGRATED_SHA: migrated } = env;
  requireMatch(SHA.test(sha) && sha === migrated, 'Production migration pin differs');
  const headers = {};
  if (env.SMOKE_PRODUCTION_ACCESS === '1') {
    const { id, secret } = productionSmokeAccess(env);
    headers['CF-Access-Client-Id'] = id;
    headers['CF-Access-Client-Secret'] = secret;
  }
  const reply = await request('https://' + DOMAIN + '/healthz', { cache: 'no-store', redirect: 'manual',
    signal: AbortSignal.timeout(5000), headers });
  const health = reply.ok ? await reply.json() : null;
  requireMatch(health?.ok === true && health.build_sha === sha, 'Production API is serving a different build');
}

async function smokeEdge(env) {
  const base = 'https://' + DOMAIN;
  const { id, secret } = productionSmokeAccess(env);
  const options = { cache: 'no-store', redirect: 'manual',
    headers: { 'CF-Access-Client-Id': id, 'CF-Access-Client-Secret': secret } };
  for (let attempt = 0; attempt < 8; attempt += 1) {
    try {
      await Promise.all(['/api/build', '/healthz', '/api/library', '/v1/'].map(path =>
        verifyProductionAccessDenial(base, path)));
      const [web] = await Promise.all([
        fetch(base + '/api/build', { ...options, signal: AbortSignal.timeout(5000) }),
        verifyLiveApi({ ...env, SMOKE_PRODUCTION_ACCESS: '1' }),
      ]);
      requireMatch(web.status === 503 && web.headers.get('cache-control') === 'no-store' &&
        web.headers.get('x-robots-tag') === 'noindex', 'Private maintenance health failed');
      return;
    } catch {
      if (attempt < 7) await delay(5000);
    }
  }
  throw new Error('Protected apex smoke failed');
}

export async function firstLaunch(mode, env, { api = cloudflare(env.CLOUDFLARE_API_TOKEN), smoke = smokeEdge } = {}) {
  const { DEPLOY_SHA: sha, ACCEPTED_SHA: accepted, CLOUDFLARE_ACCOUNT_ID: account,
    PRODUCTION_ZONE_ID: zone, WORKER_ID: worker, PRODUCTION_API_HYPERDRIVE_ID: hyperdrive,
    PRODUCTION_DB_HOST: host, PRODUCTION_DB_RUNTIME_LOGIN: user, PRODUCTION_INVITES_REQUIRED: inviteRequired } = env;
  const approvalMode = ['api-preflight', 'api-readback'].includes(mode) ? 'api' : mode;
  requireMatch(SHA.test(sha) && sha === accepted && HEX.test(account) && HEX.test(zone) &&
    env.DOMAIN === DOMAIN && env.GITHUB_RUN_ATTEMPT === '1' && approvalMode === env.ACCEPTED_MODE,
  'Wrong accepted candidate, protected mode or production apex');
  const { result } = await api('/zones/' + zone);
  requireMatch(result?.id === zone && result.name === DOMAIN && result.account?.id === account &&
    result.status === 'active', 'Production zone or account differs');
  const pins = { sha, zone, account, worker, hyperdrive, host, user, inviteRequired };
  const topology = edge(api, pins);
  if (mode === 'recover-edge') {
    const recovery = JSON.parse(env.PRODUCTION_EDGE_RECOVERY);
    requireMatch(recovery.sha === sha && recovery.zone === zone, 'Edge recovery approval differs');
    return topology.withdraw(recovery);
  }
  const status = await topology.inventory();
  requireMatch(!status.dns.length && !status.routes.length, 'Production apex is already routed');
  if (mode === 'migrate') return;
  requireMatch(env.MIGRATED_SHA === sha, 'Production migration pin differs');
  if (mode === 'hyperdrive') return provisionHyperdrive(api, pins, env);
  requireMatch(HEX.test(hyperdrive), 'Production Hyperdrive pin differs');
  await checkHyperdrive(api, pins, env);
  if (mode === 'api-preflight') {
    const { PRODUCTION_REPLACED_API_SHA: prior, PRODUCTION_REPLACED_API_DEPLOYMENT: deployment,
      PRODUCTION_REPLACED_API_VERSION: version } = env;
    const replaceQualified = env.QUALIFY_FIRST_LAUNCH === 'true' && Boolean(prior || deployment || version);
    if (replaceQualified) {
      requireMatch(SHA.test(prior) && prior !== sha && UUID.test(deployment) && UUID.test(version),
        'Unrouted API predecessor approval is incomplete');
    }
    const existing = await api(`/accounts/${account}/workers/scripts/${API}/settings`, 'GET', undefined, true);
    if (existing === null) {
      requireMatch(!replaceQualified, 'Approved unrouted API predecessor is missing');
      return { deploy: true };
    }
    const live = await checkApi(api, pins, prior);
    if (replaceQualified) {
      requireMatch(live.build === prior && live.id === deployment && live.version === version,
        'Serving API differs from the approved unrouted predecessor');
    }
    if (live.build === sha) return { deploy: false };
    const workers = await listing(api, `/accounts/${account}/workers/workers`);
    const matches = workers.filter(worker => worker.name === API);
    requireMatch(matches.length === 1 && matches[0].references &&
      Object.values(matches[0].references).every(rows => Array.isArray(rows) && !rows.length),
      'Prior production API exposure is not clear');
    return { deploy: true };
  }
  const live = await checkApi(api, pins);
  if (mode === 'api-readback') return live;
  requireMatch(mode === 'cutover' && HEX.test(worker), 'Unsupported production cutover');
  await checkMaintenance(api, pins, env);
  productionSmokeAccess(env);
  await topology.privateAccess(env, true);
  return topology.publish(() => smoke(env));
}

if (import.meta.main) {
  try {
    if (process.argv[2] === 'verify-maintenance-staging') {
      console.log(await verifyStagedMaintenance(process.env));
      process.exit(0);
    }
    const result = await firstLaunch(process.argv[2], process.env);
    if (process.argv[2] === 'api-preflight') {
      process.stdout.write(result.deploy ? 'deploy\n' : 'present\n');
    } else if (process.argv[2] === 'hyperdrive') {
      console.log('Verified production Hyperdrive ' + result);
    } else if (process.argv[2] === 'cutover') {
      console.log(JSON.stringify({ sha: process.env.DEPLOY_SHA, zone: process.env.PRODUCTION_ZONE_ID, ...result }));
    }
    if (process.argv[2] !== 'api-preflight') console.log('Protected first-launch readback passed');
  } catch (error) {
    // All guarded diagnostics are fixed strings. Do not print provider objects or secret-bearing exception text.
    console.error('First-launch operation refused. Reconcile protected records and provider audit before retrying.');
    process.exitCode = 1;
  }
}
