import { createHash } from 'node:crypto';
import { isDeepStrictEqual as equal } from 'node:util';
import { pathToFileURL } from 'node:url';
import { productionSmokeAccess } from '../bin/smoke.mjs';
import { API, DOMAIN, HEX, SHA, UUID, cloudflare, listing, serving, requireMatch as require } from './production-first-launch-provider.mjs';

const ROUTE = DOMAIN + '/rest/*';
const FLAG = 'SUBSONIC_REST_ENABLED';
const PEPPER = 'SUBSONIC_INDEX_PEPPER';
const COLLECTION = '/v1/subsonic-credentials';
const hash = value => createHash('sha256').update(value).digest('hex');
function pingResult(response, code) {
  const document = response.document?.['subsonic-response'];
  return response.status === 200 && (code === undefined ? document?.status === 'ok' :
    document?.status === 'failed' && document.error?.code === code);
}
const isPrivate = response => ['private', 'no-store'].every(directive =>
  response.headers.get('cache-control')?.toLowerCase().split(',').map(part => part.trim()).includes(directive));

function productionHttp(request, session, access, log) {
  async function send(label, path, { method = 'GET', headers, body, limit = 131072 } = {}) {
    const response = await request('https://' + DOMAIN + path, {
      method, headers, body, redirect: 'manual', signal: AbortSignal.timeout(15_000),
    });
    const chunks = [];
    let size = 0;
    for await (const chunk of response.body ?? []) {
      size += chunk.length;
      require(size <= limit, 'Public response exceeded its bound');
      chunks.push(chunk);
    }
    const bytes = Buffer.concat(chunks, size);
    const media = response.headers.get('content-type')?.split(';')[0];
    log({ operation: label, status: response.status });
    return { status: response.status, document: media === 'application/json' ? JSON.parse(bytes) : null, media, bytes, headers: response.headers };
  }
  function owner(method, suffix = '', payload) {
    require(/^[!-~]{16,8192}$/.test(session ?? '') && !session.includes(';'), 'Fresh protected member session required');
    return send('credential-' + method.toLowerCase(), COLLECTION + suffix, {
      method, headers: { ...access, Origin: 'https://' + DOMAIN, Cookie: '__Host-nntune-session=' + session,
        'Sec-Fetch-Site': 'same-origin', 'Content-Type': 'application/json' }, body: JSON.stringify(payload),
    });
  }
  function rest(label, apiKey, track, access = {}) {
    if (!apiKey) return send(label, '/rest/ping.view?v=1.16.1&c=nntune-rank159&f=json');
    const body = new URLSearchParams({ v: '1.16.1', c: 'nntune-rank159', f: 'json', apiKey });
    if (!track) return send(label, '/rest/ping.view', { method: 'POST', headers: access, body });
    body.set('id', track);
    return send(label, '/rest/stream.view', { method: 'POST', headers: { Range: 'bytes=0-4095' }, body, limit: 4096 });
  }
  return { send, owner, rest };
}

export async function run(env, { request = fetch, log = console.log } = {}) {
  const phase = env.SUBSONIC_PHASE ?? 'dry-run';
  if (phase === 'dry-run') return log({ phase, writes: 0 });
  const { CLOUDFLARE_ACCOUNT_ID: account, PRODUCTION_ZONE_ID: zone, PRODUCTION_SUBSONIC_PLAN: raw } = env;
  const digest = hash(raw);
  require(['activate', 'rollback'].includes(phase) && phase === env.PRODUCTION_SUBSONIC_MODE && env.GITHUB_RUN_ATTEMPT === '1' &&
    env.GITHUB_REF === 'refs/heads/main' && digest === env.PRODUCTION_SUBSONIC_PLAN_SHA256, 'Protected phase or plan differs');
  const plan = JSON.parse(raw);
  require(plan.workflow === env.SUBSONIC_DISPATCH_SHA && SHA.test(plan.workflow) && UUID.test(plan.attempt) && SHA.test(plan.build) &&
    [plan.api_off, plan.stream].every(pin => UUID.test(pin?.id) && UUID.test(pin?.version)) && UUID.test(plan.fixture?.track),
    'Release pins or playback track are incomplete');
  const tag = 'rank159-' + digest.slice(0, 20);
  require(HEX.test(account) && HEX.test(zone), 'Cloudflare production pins missing');
  const edge = cloudflare(env.PRODUCTION_SUBSONIC_EDGE_TOKEN, request);
  const deploy = cloudflare(env.PRODUCTION_API_DEPLOY_TOKEN, (url, options) => {
    if (options.method === 'PATCH') options.headers['Content-Type'] = 'application/merge-patch+json';
    return request(url, options);
  });
  const workers = '/accounts/' + account + '/workers';
  const script = workers + '/scripts/' + API;
  const routesPath = '/zones/' + zone + '/workers/routes';
  const patchLatest = (env, label) => deploy(workers + '/workers/' + API + '/versions/latest', 'PATCH', { env, annotations: { 'workers/tag': label } });
  const { id: accessId, secret } = productionSmokeAccess(env);
  const access = { 'CF-Access-Client-Id': accessId, 'CF-Access-Client-Secret': secret };
  const http = productionHttp(request, env.PRODUCTION_SUBSONIC_SESSION, access, log);
  const result = async path => (await edge(path)).result;
  const zoneInfo = await result('/zones/' + zone);
  require(zoneInfo?.id === zone && zoneInfo.name === DOMAIN && zoneInfo.status === 'active' && zoneInfo.account?.id === account,
    'Cloudflare zone ownership differs');
  const appPath = '/accounts/' + account + '/access/apps';
  const exactScope = (app, path) => app.domain === path && app.type === 'self_hosted' &&
    (app.self_hosted_domains ?? []).every(domain => domain === path) && (app.destinations ?? []).every(item => item.uri === path);
  const bypass = { name: tag, decision: 'bypass', precedence: 1,
    include: [{ everyone: {} }], exclude: [], require: [] };
  const policiesFor = async app => (await listing(edge, appPath + '/' + app.id + '/policies')).sort((a, b) => a.id.localeCompare(b.id));
  const denied = reply => {
    const target = URL.parse(reply.headers.get('location') ?? '');
    return reply.status === 302 && target?.protocol === 'https:' &&
      target.hostname.endsWith('.cloudflareaccess.com') && target.pathname.startsWith('/cdn-cgi/access/login/');
  };
  function ownedRest(apps) {
    const owned = apps.filter(app => app.name === tag);
    require(owned.length <= 1 && owned.every(app => UUID.test(app.id) && exactScope(app, ROUTE)), 'Unexpected REST Access scope');
    return owned[0];
  }
  async function accessState() {
    const apps = await listing(edge, appPath);
    const [apex, ...duplicate] = apps.filter(app => app.name === 'NNTune personal production');
    require(apex && !duplicate.length && UUID.test(apex.id) && exactScope(apex, DOMAIN), 'Unexpected apex Access scope');
    const rest = ownedRest(apps);
    const restPolicies = rest ? await policiesFor(rest) : [];
    require(restPolicies.length <= 1 && restPolicies.every(row => row.reusable === false &&
      Object.entries(bypass).every(([key, value]) => equal(row[key], value))),
      'Unexpected REST Access policy');
    return { app: apex, policies: await policiesFor(apex), rest, restPolicies };
  }
  const live = name => serving(edge, account, name).then(({ id, version }) => ({ id, version }));
  const version = async id => {
    require(UUID.test(id), 'Worker version identity missing');
    const details = await result(script + '/versions/' + id);
    require(details?.id === id && Array.isArray(details.resources?.bindings), 'Version readback differs');
    return details;
  };
  const bindingMap = details => new Map(details.resources.bindings.map(binding => [binding.name, binding]));
  const routes = async () => {
    const rows = await result(routesPath);
    require(Array.isArray(rows) && rows.every(row => HEX.test(row.id) && typeof row.pattern === 'string'), 'Routes unavailable');
    const scoped = rows.filter(row => row.pattern === ROUTE);
    require(scoped.length <= 1 && scoped.every(row => row.script === API), 'Unexpected REST route');
    return { ordinary: rows.filter(row => row.pattern !== ROUTE).sort((a, b) => a.id.localeCompare(b.id)), rest: scoped[0]?.id };
  };
  async function latest() {
    const { items } = await result(script + '/versions?deployable=true');
    require(items?.length && items.every(row => UUID.test(row.id) && row.metadata?.created_on), 'Latest upload unavailable');
    items.sort((a, b) => b.metadata.created_on.localeCompare(a.metadata.created_on));
    require(items[0].metadata.created_on !== items[1]?.metadata.created_on, 'Latest upload ambiguous');
    return items[0].id;
  }
  async function verifyClone(candidate) {
    const [before, after, inventory] = await Promise.all([version(plan.api_off.version), version(candidate), listing(edge, workers + '/workers')]);
    const prior = bindingMap(before);
    const next = bindingMap(after);
    const matched = inventory.filter(row => row.name === API);
    require(after.annotations?.['workers/tag'] === tag &&
      [FLAG, PEPPER].every(name => next.get(name)?.type === 'secret_text' && next.delete(name)), 'Subsonic clone ownership differs');
    require(matched.length === 1 && HEX.test(matched[0].id) && !prior.has(FLAG) && !prior.has(PEPPER) &&
      prior.size === before.resources.bindings.length && next.size === after.resources.bindings.length - 2 &&
      equal(prior, next), 'Subsonic clone binding parity failed');
    const root = workers + '/workers/' + matched[0].id + '/versions/';
    const modules = async id => {
      const row = await result(root + id + '?include=modules');
      require(row?.id === id && row.modules?.length && row.modules.every(part => part.name && part.content_base64), 'Version modules unavailable');
      return [row.modules.sort((a, b) => a.name.localeCompare(b.name)), row.main_module, row.compatibility_date, row.compatibility_flags];
    };
    require(equal(await modules(candidate), await modules(plan.api_off.version)), 'Subsonic clone module parity failed');
  }

  async function ordinaryEdge() {
    const [state, { ordinary, rest }, normalization] = await Promise.all([accessState(), routes(),
      result('/zones/' + zone + '/url_normalization')]);
    require(['incoming', 'both'].includes(normalization?.scope), 'Incoming URL normalization is off');
    const protectedPaths = ['/', COLLECTION, '/rest', '/restless', '/REST/ping.view', '/rest%2Fping.view'];
    require((await Promise.all(protectedPaths.map(path => http.send('access-control', path)))).every(denied),
      'Neighboring routes left the Access wall');
    return { ...state, route: rest, digest: hash(JSON.stringify([ordinary, state.app, state.policies, normalization])) };
  }
  async function assertOff(activating) {
    const allocation = await live(API);
    const bindings = bindingMap(await version(allocation.version));
    require(allocation.version === plan.api_off.version && !(await routes()).rest && !bindings.has(FLAG) && !bindings.has(PEPPER),
      'Subsonic-off allocation differs');
    const off = await http.rest('ping-off');
    require(!(await accessState()).rest && (denied(off) || !activating && off.status === 404), 'REST off probe failed');
    if (activating) require(bindings.get('PRIVATE_PLAYBACK_ENABLED')?.text === 'true' && bindings.get('INVITES_REQUIRED')?.text === 'true',
      'API playback or invite baseline differs');
    return allocation;
  }
  async function allocate(target, expected, force = false) {
    require(UUID.test(target) && equal(await live(API), expected), 'API allocation changed');
    await deploy(script + '/deployments' + (force ? '?force=true' : ''), 'POST',
      { strategy: 'percentage', versions: [{ version_id: target, percentage: 100 }] });
    const attached = await live(API);
    require(attached.version === target, 'API allocation readback differs');
    return attached;
  }
  async function revoke(id) {
    const deleted = await http.owner('DELETE', '/' + id);
    require(deleted.status === 200 && isPrivate(deleted) && deleted.document?.ok === true,
      'Temporary credential revocation failed');
  }
  async function credentialInventory() {
    const listed = await http.owner('GET');
    require(listed.status === 200 && isPrivate(listed) && Array.isArray(listed.document?.credentials),
      'Temporary credential inventory unavailable');
    return listed.document.credentials.filter(row => row.label === tag && row.revoked_at == null);
  }
  async function rollback() {
    const rest = ownedRest(await listing(edge, appPath));
    if (rest) await edge(appPath + '/' + rest.id, 'DELETE');
    const current = await live(API);
    const route = await routes();
    if (current.version !== plan.api_off.version) {
      await verifyClone(current.version);
      if (route.rest) await edge(routesPath + '/' + route.rest, 'DELETE');
      await allocate(plan.api_off.version, current, true);
    } else require(!route.rest, 'REST route has no owned serving candidate');
    const upload = await version(await latest());
    if (upload.resources.bindings.some(row => row.name === FLAG || row.name === PEPPER)) {
      require(upload.annotations?.['workers/tag'] === tag && upload.id !== plan.api_off.version &&
        (await latest()) === upload.id, 'Latest secret-bearing upload is not owned by this attempt');
      await patchLatest({ [FLAG]: null, [PEPPER]: null }, tag + '-off');
    }
    const clean = bindingMap(await version(await latest()));
    require(!clean.has(FLAG) && !clean.has(PEPPER), 'Latest upload retained Subsonic secrets');
    const rows = await credentialInventory();
    require(rows.length <= 1 && rows.every(row => UUID.test(row.id)), 'Temporary credential identity is ambiguous');
    if (rows.length) await revoke(rows[0].id);
    require((await credentialInventory()).length === 0, 'Temporary credential still active');
    await assertOff(false);
    log({ phase: 'rolled-back', tag, version: plan.api_off.version });
  }
  if (phase === 'rollback') return rollback();
  const offAllocation = await assertOff(true);
  const { digest: edgeDigest } = await ordinaryEdge();
  const health = await http.send('api-build', '/healthz', { headers: access });
  require(equal(await live('nntune-stream'), plan.stream) && (await result(script + '/settings')).observability?.redact_query_string === true &&
    health.document?.ok === true && health.document.build_sha === plan.build && health.status === 200, 'Serving playback build differs');
  const pepper = env.PRODUCTION_SUBSONIC_INDEX_PEPPER;
  const upload = await latest();
  require(upload === plan.api_off.version ? equal(offAllocation, plan.api_off) :
    (await version(upload)).annotations?.['workers/tag'] === tag + '-off', 'Latest upload differs from the approved version');
  require(pepper && (await credentialInventory()).length === 0 && upload === await latest(),
    'Protected keyring, latest off upload or fresh attempt differs');
  log({ phase: 'intent', tag, off: offAllocation, edge_digest: edgeDigest });
  try {
    const { result: candidate } = await patchLatest({ [FLAG]: { type: 'secret_text', text: '1' },
      [PEPPER]: { type: 'secret_text', text: pepper } }, tag);
    require(UUID.test(candidate?.id) && candidate.id !== plan.api_off.version, 'Candidate identity differs');
    await verifyClone(candidate.id);
    const allocation = await allocate(candidate.id, offAllocation);
    const issued = await http.owner('POST', '', { label: tag, auth_mode: 'apikey' });
    const { id, api_key: key } = issued.document ?? {};
    require(issued.status === 201 && isPrivate(issued) && UUID.test(id) && /^[!-~]{16,512}$/.test(key),
      'Temporary credential mint failed');
    const { result: created } = await edge(routesPath, 'POST', { pattern: ROUTE, script: API });
    const route = created?.id;
    require(HEX.test(route) && (await routes()).rest === route && equal(await live(API), allocation),
      'REST route readback differs');
    require(denied(await http.rest('ping-closed')) && pingResult(await http.rest('ping-protected', key, undefined, access)),
      'Protected REST preflight failed');
    const { result: app } = await edge(appPath, 'POST', { name: tag, type: 'self_hosted', domain: ROUTE });
    const { rest, restPolicies } = await accessState();
    require(rest && rest.id === app?.id && !restPolicies.length && denied(await http.rest('ping-closed')),
      'REST Access scope changed before opening it');
    await edge(appPath + '/' + app.id + '/policies', 'POST', bypass);
    const published = await ordinaryEdge();
    require(published.rest?.id === app.id && published.restPolicies.length === 1 && published.digest === edgeDigest &&
      published.route === route && equal(await live(API), allocation),
      'Production edge changed after REST publication');
    require(pingResult(await http.rest('ping-missing'), 40) &&
      pingResult(await http.rest('ping-invalid', 'rank159-invalid-smoke-key'), 44) &&
      pingResult(await http.rest('ping-fresh', key)), 'Public REST authentication smoke failed');
    const stream = await http.rest('stream-range', key, plan.fixture.track);
    const range = /^bytes 0-4095\/([0-9]+)$/.exec(stream.headers.get('content-range') ?? '');
    require(stream.status === 206 && stream.media === 'audio/flac' && isPrivate(stream) &&
      range && Number(range[1]) >= 4096 && stream.bytes.length === 4096 && stream.bytes.subarray(0, 4).toString() === 'fLaC' &&
      !stream.headers.get('content-disposition')?.toLowerCase().startsWith('attachment') &&
      Number.isSafeInteger(Number(range[1])), 'Public REST FLAC Range smoke failed');
    await revoke(id);
    require(pingResult(await http.rest('ping-revoked', key), 44), 'Revoked temporary credential accepted');
    log({ phase: 'active', tag, allocation, route, access_app: app.id });
  } catch {
    await rollback();
    throw new Error('Subsonic activation failed and rollback was verified');
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  await run(process.env, { log: row => console.log(JSON.stringify(row)) }).catch(() => {
    console.error('Subsonic phase failed. Reconcile redacted receipts and run the sealed rollback if needed.');
    process.exitCode = 1;
  });
}
