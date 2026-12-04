import { isDeepStrictEqual } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { productionSmokeAccess, smoke, verifyProductionAccessDenial } from '../bin/smoke.mjs';
import { verifyInviteRequired, verifyMemberBoundary, verifyPublicHomes } from '../bin/production-public-smoke.mjs';
import { API, DOMAIN, HEX, SHA, UUID, cloudflare, listing, requireMatch, serving } from './production-first-launch-provider.mjs';

const WWW = 'www.' + DOMAIN;
const WEB_ROUTE = { pattern: WWW + '/*', script: 'nntune-web' };
const WWW_DNS = { type: 'AAAA', name: WWW, content: '100::', proxied: true, ttl: 1 };
const PUBLIC_POLICY = { name: 'NNTune public edge', decision: 'bypass', precedence: 3,
  include: [{ everyone: {} }], exclude: [], require: [] };
const has = (row, shape) => Object.entries(shape).every(([key, value]) => isDeepStrictEqual(row[key], value));
const scopes = app => [app.domain, ...(app.self_hosted_domains ?? []),
  ...(app.destinations ?? []).map(({ uri }) => uri)].filter(Boolean);
function coversHost(pattern, name) {
  const host = pattern.replace(/^https?:\/\//i, '').split('/')[0].replace(/\.$/, '').toLowerCase();
  return host === name || (host.startsWith('*') && name.endsWith(host.slice(1)));
}

async function retry(check, wait) {
  for (let attempt = 0; ; attempt += 1) {
    try { return await check(); }
    catch (error) {
      if (attempt === 11) throw error;
      await wait(10_000);
    }
  }
}

export async function openPublicEdge(env, {
  restore = false, edge = cloudflare(env.PRODUCTION_EDGE_API_TOKEN), worker = cloudflare(env.CLOUDFLARE_API_TOKEN),
  homes = verifyPublicHomes, member = verifyMemberBoundary, invite = verifyInviteRequired,
  requireWall = verifyProductionAccessDenial, publicWeb = smoke, wait = delay,
} = {}) {
  const { CLOUDFLARE_ACCOUNT_ID: account, PRODUCTION_ZONE_ID: zone, DEPLOY_SHA: sha } = env;
  requireMatch(HEX.test(account) && HEX.test(zone) && SHA.test(sha), 'Production edge pins missing');
  requireMatch(!restore || sha === env.ACCEPTED_SHA, 'Public edge recovery requires the accepted build');
  const { id, secret } = productionSmokeAccess(env);
  const headers = { 'CF-Access-Client-Id': id, 'CF-Access-Client-Secret': secret };
  const dns = `/zones/${zone}/dns_records`;
  const routes = `/zones/${zone}/workers/routes`;
  const apps = `/accounts/${account}/access/apps`;
  const { result: zoneRecord } = await edge(`/zones/${zone}`);
  requireMatch(zoneRecord?.id === zone && zoneRecord.name === DOMAIN && zoneRecord.account?.id === account &&
    zoneRecord.status === 'active', 'Production zone or account differs');
  const publicApps = (await listing(edge, apps)).filter(app => scopes(app).some(scope =>
    coversHost(scope, DOMAIN) || coversHost(scope, WWW)));
  const [app] = publicApps;
  requireMatch(publicApps.length === 1 && UUID.test(app?.id), 'Unexpected public Access inventory');
  const { result: detail } = await edge(apps + '/' + app.id);
  requireMatch(detail?.id === app.id && detail.name === 'NNTune personal production' && detail.type === 'self_hosted' &&
    detail.domain === DOMAIN && scopes(detail).every(scope => scope === DOMAIN), 'Production Access scope differs');
  const policies = apps + '/' + app.id + '/policies';
  const policy = async () => {
    const entries = await listing(edge, policies);
    const matches = entries.filter(row => row.name === PUBLIC_POLICY.name || row.precedence === PUBLIC_POLICY.precedence);
    requireMatch(matches.length <= 1 && matches.every(row => UUID.test(row.id) && row.reusable === false && has(row, PUBLIC_POLICY)),
      'Unexpected public Access policy');
    return matches[0];
  };
  const inventory = async () => {
    const [{ result: records, result_info: info }, { result: rows }] = await Promise.all([
      edge(dns + '?name.exact=' + WWW + '&page=1&per_page=50'), edge(routes),
    ]);
    requireMatch(info?.page === 1 && info.total_pages === 1 && info.count === records?.length && Array.isArray(rows),
      'Incomplete production www inventory');
    const result = [[dns, records, WWW_DNS], [routes, rows.filter(row => coversHost(row.pattern, WWW)), WEB_ROUTE]];
    requireMatch(result.every(([, records, shape]) => records.length <= 1 && records.every(row => HEX.test(row.id) && has(row, shape))),
      'Unexpected production www state');
    return result;
  };
  async function restoreEdge() {
    const [active, records] = await Promise.all([policy(), inventory()]);
    if (active) await edge(policies + '/' + active.id, 'DELETE');
    for (const [path, rows] of records) {
      if (rows.length === 1) await edge(path + '/' + rows[0].id, 'DELETE');
    }
    await retry(async () => {
      await requireWall('https://' + DOMAIN, '/');
      await member({ headers });
      requireMatch(!(await policy()) && (await inventory()).every(([, rows]) => !rows.length), 'Public edge restore is incomplete');
    }, wait);
  }
  if (restore) return restoreEdge();

  const api = await serving(worker, account, API);
  const { result: version } = await worker(api.path + '/versions/' + api.version);
  const bindings = new Map(version.resources?.bindings?.map(binding => [binding.name, binding.text]));
  requireMatch(bindings.get('BUILD_SHA') === sha, 'Serving API build differs');
  requireMatch(bindings.get('INVITES_REQUIRED') === 'true', 'Serving API invite requirement differs');
  const [active, records] = await Promise.all([policy(), inventory()]);
  if (!active) {
    await requireWall('https://' + DOMAIN, '/');
    await member({ headers });
    await invite({ headers });
  }
  try {
    for (const [path, rows, shape] of records.toReversed()) {
      if (!rows.length) await edge(path, 'POST', shape);
    }
    if (!active) await edge(policies, 'POST', PUBLIC_POLICY);
    await retry(async () => {
      await homes();
      await member();
      await invite();
      const failures = await publicWeb('https://' + DOMAIN, { expectedSha: sha });
      requireMatch(failures === 0 && await policy(), 'Public edge smoke or policy readback failed');
    }, wait);
  } catch {
    try { await restoreEdge(); }
    catch { throw new Error('Public edge rollback was not verified. Dispatch protected public edge recovery.'); }
    throw new Error('Public edge smoke failed. The prior Access app and www state were restored.');
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    await openPublicEdge(process.env, { restore: process.argv[2] === 'restore' });
    console.log('Production public edge change verified.');
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
