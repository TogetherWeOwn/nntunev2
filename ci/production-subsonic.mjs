import { createHash } from 'node:crypto';
import { isDeepStrictEqual as equal } from 'node:util';
import { pathToFileURL } from 'node:url';
import {
  API, DOMAIN, HEX, SHA, UUID, cloudflare, listing, serving, requireMatch as require,
} from './production-first-launch-provider.mjs';

const STREAM = 'nntune-stream';
const ROUTE = DOMAIN + '/rest/*';
const FLAG = 'SUBSONIC_REST_ENABLED';
const PEPPER = 'SUBSONIC_INDEX_PEPPER';
const COLLECTION = '/v1/subsonic-credentials';
const START = Date.parse('2026-12-05T18:00:00Z');
const DIGEST = /^[0-9a-f]{64}$/;
const hash = value => createHash('sha256').update(value).digest('hex');
const good = response => response.status === 200 && response.document?.['subsonic-response']?.status === 'ok';
const error = (response, code) => response.status === 200 &&
  response.document?.['subsonic-response']?.status === 'failed' &&
  response.document['subsonic-response'].error?.code === code;
const isPrivate = response => ['private', 'no-store'].every(directive =>
  response.headers.get('cache-control')?.toLowerCase().split(',').map(part => part.trim()).includes(directive));

function validate(env, now) {
  const phase = env.SUBSONIC_PHASE;
  const raw = env.PRODUCTION_SUBSONIC_PLAN;
  require(['snapshot', 'activate', 'rollback'].includes(phase) && phase === env.PRODUCTION_SUBSONIC_MODE &&
    env.GITHUB_REF === 'refs/heads/main' && SHA.test(env.SUBSONIC_DISPATCH_SHA) &&
    env.SUBSONIC_DISPATCH_SHA === env.PRODUCTION_SUBSONIC_WORKFLOW_SHA && now >= START &&
    hash(raw) === env.PRODUCTION_SUBSONIC_PLAN_SHA256, 'Protected phase, plan or change window differs');
  const plan = JSON.parse(raw);
  require(UUID.test(plan.attempt) && SHA.test(plan.build) && DIGEST.test(plan.edge_digest) &&
    [plan.api_off, plan.stream].every(pin => UUID.test(pin?.id) && UUID.test(pin?.version)) &&
    UUID.test(plan.fixture?.track) && Number.isSafeInteger(plan.fixture.bytes) &&
    plan.fixture.bytes >= 4096 && DIGEST.test(plan.fixture.prefix_sha256) &&
    Date.parse(plan.music_proof_at) >= START && Date.parse(plan.music_proof_at) <= now &&
    ['music_proof', 'access_off_proof', 'lane_proof', 'staging_proof', 'ci_run', 'release_review'].every(name =>
      typeof plan[name] === 'string' && plan[name].trim().length > 0 && plan[name].length <= 512),
  'Sealed release pins or evidence are incomplete');
  return plan;
}

function productionHttp(request, session, log) {
  async function send(label, path, { method = 'GET', headers = {}, body } = {}, host = DOMAIN, limit = 131072) {
    const start = performance.now();
    const response = await request('https://' + host + path, {
      method, headers, body, redirect: 'manual', signal: AbortSignal.timeout(15_000),
    });
    let first = performance.now();
    const chunks = [];
    let size = 0;
    for await (const chunk of response.body ?? []) {
      if (!chunks.length) first = performance.now();
      size += chunk.length;
      require(size <= limit, 'Public response exceeded its bound');
      chunks.push(chunk);
    }
    const bytes = Buffer.concat(chunks, size);
    const media = response.headers.get('content-type')?.split(';')[0];
    const document = media === 'application/json' ? JSON.parse(bytes.toString('utf8')) : null;
    log({ operation: label, status: response.status, ttfb_ms: Math.round(first - start),
      total_ms: Math.round(performance.now() - start) });
    return { status: response.status, document, media, bytes, headers: response.headers };
  }
  function owner(method, suffix = '', payload) {
    require(/^[!-~]{16,8192}$/.test(session ?? '') && !session.includes(';'), 'Fresh protected member session required');
    return send('credential-' + method.toLowerCase(), COLLECTION + suffix, {
      method, headers: { Origin: 'https://' + DOMAIN, Cookie: '__Host-nntune-session=' + session,
        'Sec-Fetch-Site': 'same-origin', 'Content-Type': 'application/json' }, body: JSON.stringify(payload),
    });
  }
  function rest(label, apiKey, track) {
    const body = new URLSearchParams({ v: '1.16.1', c: 'nntune-rank159', f: 'json' });
    if (apiKey) body.set('apiKey', apiKey);
    if (track) body.set('id', track);
    const path = track ? '/rest/stream.view' : '/rest/ping.view';
    const headers = track ? { Range: 'bytes=0-4095' } : {};
    return send(label, path, { method: 'POST', headers, body }, DOMAIN, track ? 4096 : 131072);
  }
  return { send, owner, rest };
}

export async function run(env, { request = fetch, now = Date.now(), log = console.log } = {}) {
  const phase = env.SUBSONIC_PHASE ?? 'dry-run';
  if (phase === 'dry-run') {
    log({ phase, writes: 0, target: API, route: ROUTE });
    return;
  }
  const plan = validate(env, now);
  const tag = 'rank159-' + hash(env.PRODUCTION_SUBSONIC_PLAN).slice(0, 20);
  const account = env.CLOUDFLARE_ACCOUNT_ID;
  const zone = env.PRODUCTION_ZONE_ID;
  require(HEX.test(account) && HEX.test(zone), 'Cloudflare production pins missing');
  const edge = cloudflare(env.PRODUCTION_EDGE_API_TOKEN, request);
  const deploy = phase === 'snapshot' ? null : cloudflare(env.PRODUCTION_API_DEPLOY_TOKEN, request);
  const workers = '/accounts/' + account + '/workers';
  const script = workers + '/scripts/' + API;
  const routesPath = '/zones/' + zone + '/workers/routes';
  const { result: zoneInfo } = await edge('/zones/' + zone);
  require(zoneInfo?.id === zone && zoneInfo.name === DOMAIN && zoneInfo.status === 'active' &&
    zoneInfo.account?.id === account, 'Cloudflare zone ownership differs');

  const http = productionHttp(request, env.PRODUCTION_SUBSONIC_SESSION, log);
  const result = async path => (await edge(path)).result;
  const live = async name => {
    const { id, version } = await serving(edge, account, name);
    return { id, version };
  };
  const version = async id => {
    require(UUID.test(id), 'Worker version identity missing');
    const details = await result(script + '/versions/' + id);
    require(details?.id === id && Array.isArray(details.resources?.bindings), 'Version readback differs');
    return details;
  };
  const bindingMap = details => new Map(details.resources.bindings.map(binding => [binding.name, binding]));
  const routes = async () => {
    const rows = await result(routesPath);
    require(Array.isArray(rows) && rows.every(row => HEX.test(row.id) && typeof row.pattern === 'string'),
      'Routes unavailable');
    const matches = rows.filter(row => row.pattern === ROUTE);
    require(matches.length <= 1 && matches.every(row => row.script === API), 'Unexpected REST route');
    return { ordinary: rows.filter(row => row.pattern !== ROUTE).sort((a, b) => a.id.localeCompare(b.id)),
      rest: matches[0]?.id };
  };
  async function latest() {
    const { items } = await result(script + '/versions?deployable=true');
    require(Array.isArray(items) && items.length > 0 && items.every(row =>
      UUID.test(row.id) && typeof row.metadata?.created_on === 'string'), 'Latest upload unavailable');
    items.sort((a, b) => b.metadata.created_on.localeCompare(a.metadata.created_on));
    require(items[0].metadata.created_on !== items[1]?.metadata.created_on, 'Latest upload ambiguous');
    return items[0].id;
  }
  async function verifyClone(candidate) {
    const [before, after, inventory] = await Promise.all([
      version(plan.api_off.version), version(candidate), listing(edge, workers + '/workers'),
    ]);
    const prior = bindingMap(before);
    const next = bindingMap(after);
    const matched = inventory.filter(row => row.name === API);
    require(matched.length === 1 && HEX.test(matched[0].id) &&
      prior.size === before.resources.bindings.length && next.size === after.resources.bindings.length &&
      !prior.has(FLAG) && !prior.has(PEPPER) && after.annotations?.['workers/tag'] === tag &&
      [FLAG, PEPPER].every(name => next.get(name)?.type === 'secret_text' && next.delete(name)) &&
      equal(prior, next), 'Subsonic clone binding parity failed');
    const root = workers + '/workers/' + matched[0].id + '/versions/';
    const modules = async id => {
      const row = await result(root + id + '?include=modules');
      require(row?.id === id && Array.isArray(row.modules) && row.modules.length &&
        row.modules.every(part => part.name && part.content_base64) &&
        new Set(row.modules.map(part => part.name)).size === row.modules.length, 'Version modules unavailable');
      return { modules: row.modules.sort((a, b) => a.name.localeCompare(b.name)),
        main: row.main_module, date: row.compatibility_date, flags: row.compatibility_flags };
    };
    require(equal(await modules(candidate), await modules(plan.api_off.version)), 'Subsonic clone module parity failed');
  }

  async function controls(apiLive, routeState) {
    const [stream, settings, schedule, health, home, www, anon, invitation, inventory] = await Promise.all([
      live(STREAM), result(script + '/settings'), result(script + '/schedules'), http.send('api-build', '/healthz'),
      http.send('apex', '/', { method: 'HEAD' }), http.send('www', '/', { method: 'HEAD' }, 'www.' + DOMAIN),
      http.send('anonymous-credential-denial', COLLECTION),
      http.send('invite-denial', '/v1/auth/passkey/register/start', {
        method: 'POST', headers: { Origin: 'https://' + DOMAIN, 'Content-Type': 'application/json' },
        body: JSON.stringify({ email: 'nntune-subsonic-smoke@example.invalid' }),
      }),
      listing(edge, workers + '/domains'),
    ]);
    const bindings = bindingMap(await version(apiLive.version));
    const appPath = '/accounts/' + account + '/access/apps';
    const scopes = app => [app.domain, ...(app.self_hosted_domains ?? []), ...(app.destinations ?? [])
      .map(item => item.uri)].filter(Boolean);
    const overlaps = scope => {
      const hostname = scope.replace(/^https?:\/\//i, '').toLowerCase().split('/')[0];
      const glob = hostname.split('*').map(part => part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('.*');
      return [DOMAIN, 'www.' + DOMAIN].some(host => new RegExp('^' + glob + '$').test(host));
    };
    const apps = (await listing(edge, appPath)).filter(app => scopes(app).some(overlaps));
    require(apps.length === 1 && UUID.test(apps[0].id), 'Unexpected Access scope');
    const app = await result(appPath + '/' + apps[0].id);
    const policies = (await listing(edge, appPath + '/' + apps[0].id + '/policies')).sort((a, b) => a.id.localeCompare(b.id));
    const bypass = policies.filter(row => row.decision === 'bypass');
    require(app.type === 'self_hosted' && app.name === 'NNTune personal production' &&
      equal(new Set(scopes(app)), new Set([DOMAIN])) && bypass.length === 1 &&
      bypass[0].name === 'NNTune public edge' && bypass[0].precedence === 3 && bypass[0].reusable === false &&
      equal(bypass[0].include, [{ everyone: {} }]) && equal(bypass[0].exclude, []) && equal(bypass[0].require, []),
    'Approved Access-OFF public policy differs');
    const expected = new Map([
      [DOMAIN + '/*', 'nntune-web'], ['www.' + DOMAIN + '/*', 'nntune-web'],
      ...['/v1/*', '/api/library', '/healthz'].map(path => [DOMAIN + path, API]),
    ]);
    const ordinary = routeState.ordinary.filter(row => overlaps(row.pattern) || row.script === API);
    require(ordinary.length === expected.size && equal(new Map(ordinary.map(row => [row.pattern, row.script])), expected) &&
      !inventory.some(row => overlaps(row.hostname) || row.service === API) &&
      equal(stream, plan.stream) && settings.observability?.redact_query_string === true &&
      equal(schedule.schedules?.map(row => row.cron), ['*/5 * * * *']) && bindings.get('STREAM')?.service === STREAM &&
      bindings.get('PRIVATE_PLAYBACK_ENABLED')?.text === 'true' && bindings.get('INVITES_REQUIRED')?.text === 'true' &&
      bindings.get('BUILD_SHA')?.text === plan.build && health.status === 200 &&
      health.document?.ok === true && health.document.build_sha === plan.build && home.status === 200 &&
      www.status === 200 && anon.status === 401 && anon.media === 'application/json' &&
      invitation.status === 401 && invitation.document?.code === 'invalid_invite', 'Ordinary production controls drifted');
    const digest = hash(JSON.stringify({ ordinary, app, policies, observability: settings.observability,
      placement: settings.placement, limits: settings.limits, logpush: settings.logpush }));
    require(phase === 'snapshot' || digest === plan.edge_digest, 'Sealed production edge digest differs');
    return digest;
  }

  async function assertOff(exact) {
    const allocation = await live(API);
    const route = await routes();
    const bindings = bindingMap(await version(allocation.version));
    require(allocation.version === plan.api_off.version && (!exact || equal(allocation, plan.api_off)) &&
      !route.rest && !bindings.has(FLAG) && !bindings.has(PEPPER), 'Subsonic-off allocation differs');
    const digest = await controls(allocation, route);
    const ping = await http.rest('ping-off');
    require(ping.status === 404 && !ping.document?.['subsonic-response'], 'Public REST off probe failed');
    return digest;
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
    const current = await live(API);
    const route = await routes();
    if (current.version !== plan.api_off.version) {
      await verifyClone(current.version);
      require(equal(await live(API), current) && (await routes()).rest === route.rest, 'API allocation changed before rollback');
      if (route.rest) await edge(routesPath + '/' + route.rest, 'DELETE');
      require(!(await routes()).rest, 'REST route removal not confirmed');
      await allocate(plan.api_off.version, current, true);
    } else {
      require(!route.rest, 'REST route has no owned serving candidate');
    }
    const rows = await credentialInventory();
    require(rows.length <= 1 && rows.every(row => UUID.test(row.id)), 'Temporary credential identity is ambiguous');
    if (rows.length) await revoke(rows[0].id);
    require((await credentialInventory()).length === 0, 'Temporary credential still active');
    await assertOff(false);
    log({ phase: 'rolled-back', tag, version: plan.api_off.version });
  }

  if (phase === 'rollback') return rollback();
  const edgeDigest = await assertOff(true);
  if (phase === 'snapshot') return log({ phase, edge_digest: edgeDigest });
  const pepper = env.PRODUCTION_SUBSONIC_INDEX_PEPPER;
  require(pepper && await latest() === plan.api_off.version && (await credentialInventory()).length === 0,
    'Protected keyring, latest off upload or fresh attempt differs');
  log({ phase: 'intent', tag, off: plan.api_off });
  try {
    const patched = cloudflare(env.PRODUCTION_API_DEPLOY_TOKEN, (url, options) => request(url, {
      ...options, headers: { ...options.headers, 'Content-Type': 'application/merge-patch+json' },
    }));
    const { result: candidate } = await patched(workers + '/workers/' + API + '/versions/latest', 'PATCH', {
      env: { [FLAG]: { type: 'secret_text', text: '1' }, [PEPPER]: { type: 'secret_text', text: pepper } },
      annotations: { 'workers/tag': tag, 'workers/message': 'Enable private Subsonic clients' },
    });
    require(UUID.test(candidate?.id) && candidate.id !== plan.api_off.version, 'Candidate identity differs');
    await verifyClone(candidate.id);
    await assertOff(true);
    const allocation = await allocate(candidate.id, plan.api_off);
    const issued = await http.owner('POST', '', { label: tag, auth_mode: 'apikey' });
    const id = issued.document?.id;
    const key = issued.document?.api_key;
    require(issued.status === 201 && isPrivate(issued) && UUID.test(id) && /^[!-~]{16,512}$/.test(key),
      'Temporary credential mint failed');
    require(equal(await live(API), allocation) && !(await routes()).rest, 'Edge changed before route publication');
    const { result: created } = await edge(routesPath, 'POST', { pattern: ROUTE, script: API });
    const route = await routes();
    require(HEX.test(created?.id) && route.rest === created.id && equal(await live(API), allocation),
      'REST route readback differs');
    await controls(allocation, route);
    require(error(await http.rest('ping-missing'), 40) &&
      error(await http.rest('ping-invalid', 'rank159-invalid-smoke-key'), 44) &&
      good(await http.rest('ping-fresh', key)), 'Public REST authentication smoke failed');
    const fixture = plan.fixture;
    const stream = await http.rest('stream-range', key, fixture.track);
    require(stream.status === 206 && stream.media === 'audio/flac' && isPrivate(stream) &&
      stream.headers.get('content-range') === 'bytes 0-4095/' + fixture.bytes && stream.bytes.length === 4096 &&
      !stream.headers.get('content-disposition')?.toLowerCase().startsWith('attachment') &&
      hash(stream.bytes) === fixture.prefix_sha256, 'Public REST FLAC Range smoke failed');
    await revoke(id);
    require(error(await http.rest('ping-revoked', key), 44), 'Revoked temporary credential accepted');
    log({ phase: 'active', tag, allocation, route: route.rest });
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
