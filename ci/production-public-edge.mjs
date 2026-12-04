import { isDeepStrictEqual } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { productionSmokeAccess, smoke, verifyProductionAccessDenial } from '../bin/smoke.mjs';
import { verifyInviteRequired, verifyMemberBoundary, verifyPublicHomes } from '../bin/production-public-smoke.mjs';
import { API, DOMAIN, HEX, SHA, UUID, cloudflare, listing, requireMatch, serving } from './production-first-launch-provider.mjs';

const WWW = 'www.' + DOMAIN;
const WEB_ROUTE = { pattern: WWW + '/*', script: 'nntune-web' };
const WWW_DNS = { type: 'AAAA', name: WWW, content: '100::', proxied: true, ttl: 1 };
const ACCESS_NAME = 'NNTune personal production';
const policyFields = ['name', 'decision', 'precedence', 'include', 'exclude', 'require'];
const appFields = ['name', 'type', 'domain', 'destinations', 'self_hosted_domains', 'session_duration',
  'allowed_idps', 'app_launcher_visible', 'auto_redirect_to_identity', 'eager_redirect_cookie_setting',
  'enable_binding_cookie', 'http_only_cookie_attribute', 'options_preflight_bypass', 'tags'];

const select = (record, fields) => Object.fromEntries(fields.filter(key => key in record).map(key => [key, record[key]]));
const has = (record, shape) => isDeepStrictEqual(select(record, Object.keys(shape)), shape);
const scopes = (app) => [app.domain, ...(app.self_hosted_domains ?? []),
  ...(app.destinations ?? []).map(({ uri }) => uri)].filter(Boolean);
function matchesPublicHost(scope) {
  const host = scope.replace(/^https?:\/\//i, '').split('/')[0].replace(/\.$/, '').toLowerCase();
  return [DOMAIN, WWW, 'stream.' + DOMAIN, 'api.' + DOMAIN].some(name =>
    host === name || (host.startsWith('*') && name.endsWith(host.slice(1))));
}

async function retry(check, wait) {
  for (let attempt = 0; ; attempt += 1) {
    try { return await check(); }
    catch (error) {
      if (attempt === 7) throw error;
      await wait(5_000);
    }
  }
}

export async function openPublicEdge(env, {
  edge = cloudflare(env.PRODUCTION_EDGE_API_TOKEN),
  worker = cloudflare(env.CLOUDFLARE_API_TOKEN),
  homes = verifyPublicHomes, member = verifyMemberBoundary, invite = verifyInviteRequired,
  requireWall = verifyProductionAccessDenial, publicWeb = smoke, wait = delay,
} = {}) {
  const { CLOUDFLARE_ACCOUNT_ID: account, PRODUCTION_ZONE_ID: zone, DEPLOY_SHA: sha } = env;
  requireMatch(HEX.test(account) && HEX.test(zone) && SHA.test(sha), 'Production edge pins missing');
  const { id, secret } = productionSmokeAccess(env);
  const headers = { 'CF-Access-Client-Id': id, 'CF-Access-Client-Secret': secret };
  const dns = '/zones/' + zone + '/dns_records';
  const routes = '/zones/' + zone + '/workers/routes';
  const apps = '/accounts/' + account + '/access/apps';
  const publicAccess = async () => (await listing(edge, apps)).filter(app => scopes(app).some(matchesPublicHost));
  const wwwDns = async () => (await edge(dns + '?name.exact=' + WWW)).result;
  const wwwRoutes = async () => (await edge(routes)).result.filter(row => row.pattern.startsWith(WWW));
  const zoneRecord = (await edge('/zones/' + zone)).result;
  requireMatch(zoneRecord?.id === zone && zoneRecord.name === DOMAIN && zoneRecord.account?.id === account &&
    zoneRecord.status === 'active', 'Production zone or account differs');
  const [access, initialDns, initialRoutes, api] = await Promise.all([
    publicAccess(), wwwDns(), wwwRoutes(), serving(worker, account, API),
  ]);
  requireMatch(initialDns.length === 0 && initialRoutes.length === 0, 'Production www already has edge state');
  const [app] = access;
  requireMatch(access.length === 1 && UUID.test(app?.id) && app.name === ACCESS_NAME &&
    app.type === 'self_hosted' && scopes(app).every(scope => scope === DOMAIN), 'Unexpected public Access inventory');
  const { result: detail } = await edge(apps + '/' + app.id);
  requireMatch(detail?.id === app.id && detail.domain === DOMAIN &&
    scopes(detail).every(scope => scope === DOMAIN), 'Production Access application changed');
  const { result: version } = await worker(api.path + '/versions/' + api.version);
  const bindings = new Map(version.resources?.bindings?.map(binding => [binding.name, binding.text]));
  requireMatch(bindings.get('BUILD_SHA') === sha && bindings.get('INVITES_REQUIRED') === 'true',
    'Serving API build or invite requirement differs');
  const policies = await listing(edge, apps + '/' + app.id + '/policies');
  requireMatch(policies.length > 0 && policies.every(policy => policy.reusable === false &&
    policyFields.every(key => key in policy)), 'Production Access policies are incomplete');
  const appConfig = select(detail, appFields);
  const policyConfig = policies.map(policy => select(policy, policyFields));
  await requireWall('https://' + DOMAIN, '/');
  await member({ headers });
  await invite({ headers });

  try {
    await edge(routes, 'POST', WEB_ROUTE);
    await edge(dns, 'POST', WWW_DNS);
    await edge(apps + '/' + app.id, 'DELETE');
    await retry(async () => {
      await homes();
      await member();
      await invite();
      const failures = await publicWeb('https://' + DOMAIN, { expectedSha: sha, expectRum: env.EXPECT_RUM === 'true' });
      requireMatch(failures === 0, 'Public Web build or analytics smoke failed');
      requireMatch((await publicAccess()).length === 0, 'Public Access scope still exists');
    }, wait);
  } catch {
    try {
      const current = await publicAccess();
      if (current.length === 0) {
        await edge(apps, 'POST', { ...appConfig, policies: policyConfig });
      } else {
        requireMatch(current.length === 1 && current[0].id === app.id, 'Production Access writer changed');
      }
      const [restored] = await publicAccess();
      requireMatch(restored && has(restored, appConfig), 'Access rollback configuration differs');
      const restoredPolicies = await listing(edge, apps + '/' + restored.id + '/policies');
      const byOrder = (rows) => rows.map(row => select(row, policyFields)).sort((a, b) => a.precedence - b.precedence);
      requireMatch(isDeepStrictEqual(byOrder(restoredPolicies), byOrder(policies)), 'Access rollback policies differ');
      for (const [path, rows, shape] of [[dns, await wwwDns(), WWW_DNS], [routes, await wwwRoutes(), WEB_ROUTE]]) {
        requireMatch(rows.length <= 1 && rows.every(row => HEX.test(row.id) && has(row, shape)), 'Unexpected www rollback state');
        if (rows.length === 1) await edge(path + '/' + rows[0].id, 'DELETE');
      }
      await retry(async () => {
        await requireWall('https://' + DOMAIN, '/');
        await member({ headers });
        requireMatch((await wwwDns()).length === 0 && (await wwwRoutes()).length === 0, 'www rollback was incomplete');
      }, wait);
    } catch {
      throw new Error('Public edge rollback was not verified. Reconcile production before another write.');
    }
    throw new Error('Public edge smoke failed. The prior Access app and www state were restored.');
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    await openPublicEdge(process.env);
    console.log('Both public hosts passed and the member-session boundary was verified.');
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
