import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { run } from '../production-subsonic.mjs';
import { featureArm } from '../production-feature-arm.mjs';
import { cloudflare } from '../production-first-launch-provider.mjs';

const DOMAIN = 'nntune.com';
const account = '1'.repeat(32);
const zone = '2'.repeat(32);
const build = '3'.repeat(40);
const uuid = value => String(value).padStart(8, '0') + '-0000-0000-0000-000000000000';
const [attempt, offDeployment, offVersion, streamDeployment, streamVersion,
  candidate, activeDeployment, restoredDeployment, appId, policyId, track, credential, scrubbed] =
  Array.from({ length: 13 }, (_, i) => uuid(i + 1));
const now = Date.parse('2026-12-05T19:00:00Z');
const audio = Buffer.alloc(4096, 42);
audio.write('fLaC');
const restAppId = uuid(41);
const wall = () => new Response(null, { status: 302, headers: {
  location: 'https://test.cloudflareaccess.com/cdn-cgi/access/login/fixture',
} });
const sha256 = value => createHash('sha256').update(value).digest('hex');
const plan = {
  attempt, build, workflow: build, api_off: { id: offDeployment, version: offVersion },
  stream: { id: streamDeployment, version: streamVersion },
  fixture: { track },
};
const routeId = 'c'.repeat(32);
const paths = ['/v1/*', '/api/library', '/healthz', '/*', ''];
const ordinary = paths.map((path, i) => ({ id: String(i).repeat(32),
  pattern: path ? DOMAIN + path : 'www.' + DOMAIN + '/*', script: i < 3 ? 'nntune-api' : 'nntune-web' }));
const app = { id: appId, domain: DOMAIN, type: 'self_hosted', name: 'NNTune personal production' };
const policy = { id: policyId, decision: 'bypass', name: 'NNTune public edge', precedence: 3,
  include: [{ everyone: {} }], exclude: [], require: [], reusable: false };
const members = {
  cookie: 'synthetic-cookie-value-1234', pepper: 'synthetic-pepper-value-1234', key: 'example'.repeat(4),
};
const apiBindings = [
  { type: 'plain_text', name: 'BUILD_SHA', text: build },
  { type: 'plain_text', name: 'PRIVATE_PLAYBACK_ENABLED', text: 'true' },
  { type: 'plain_text', name: 'INVITES_REQUIRED', text: 'true' },
  { type: 'service', name: 'STREAM', service: 'nntune-stream' },
];
const wrap = (result, code = 200) => Response.json({ success: code === 200, result, errors: [] }, { status: code });
const privateHeaders = { 'Cache-Control': 'private, no-store' };
const subsonic = (status, error) => Response.json({ 'subsonic-response': { status, error: error && { code: error } } });

export function fixture(fault, publicEdge = false) {
  const expectedRoutes = publicEdge ? ordinary : ordinary.slice(0, -1);
  let restApp;
  let restPolicy;
  let api = { ...plan.api_off };
  let route = false;
  let latest = ['foreign-upload', 'foreign-scrub'].includes(fault) ? scrubbed : offVersion;
  let row;
  let tag;
  let injected = false;
  const writes = [];
  const evidence = [];
  const thisPlan = structuredClone(plan);
  const productionEnv = {
    GITHUB_REF: 'refs/heads/main', GITHUB_RUN_ATTEMPT: '1', SUBSONIC_DISPATCH_SHA: build,
    CLOUDFLARE_ACCOUNT_ID: account, PRODUCTION_ZONE_ID: zone, PRODUCTION_SUBSONIC_EDGE_TOKEN: 'edge-test',
    PRODUCTION_API_DEPLOY_TOKEN: 'deploy-test', PRODUCTION_SUBSONIC_SESSION: members.cookie,
    PRODUCTION_SUBSONIC_INDEX_PEPPER: members.pepper,
    PRODUCTION_ACCESS_CLIENT_ID: 'fixture-access-id', PRODUCTION_ACCESS_CLIENT_SECRET: 'fixture-access-secret',
  };
  function fail(operation) {
    if (fault === operation && !injected) {
      injected = true;
      throw new Error('test transport failure after ' + operation);
    }
  }
  async function request(url, options = {}) {
    const { hostname, pathname: p, searchParams } = new URL(url);
    const method = options.method;
    const body = options.body;
    if (hostname === 'api.cloudflare.com') {
      assert.equal(options.headers.Authorization, 'Bearer ' +
        (['PATCH'].includes(method) || method === 'POST' && p.endsWith('/deployments') ? 'deploy-test' : 'edge-test'));
      if (p.endsWith('/zones/' + zone)) return wrap({ id: zone, name: DOMAIN, status: 'active', account: { id: account } });
      if (p.endsWith('/zones/' + zone + '/url_normalization')) {
        assert.equal(method, 'GET');
        return wrap({ scope: fault === 'normalization-off' ? 'none' : 'incoming', type: 'rfc3986' });
      }
      if (p.endsWith('/routes')) {
        if (method === 'POST') {
          assert.deepEqual(JSON.parse(body), { pattern: DOMAIN + '/rest/*', script: 'nntune-api' });
          route = true;
          writes.push('publish');
          fail('publish');
          return wrap({ id: routeId });
        }
        return wrap(route ? [...expectedRoutes, { id: routeId, pattern: DOMAIN + '/rest/*',
          script: 'nntune-api' }] : expectedRoutes);
      }
      if (p.endsWith('/routes/' + routeId)) {
        assert.equal(method, 'DELETE');
        route = false;
        writes.push('remove');
        fail('remove');
        return wrap({});
      }
      if (p.endsWith('/subdomain')) return wrap({ enabled: false, previews_enabled: false });
      if (p.endsWith('/deployments')) {
        if (method === 'POST') {
          const version = JSON.parse(body).versions[0].version_id;
          assert.equal(searchParams.has('force'), version === offVersion);
          assert.equal(route, false);
          api = { id: version === offVersion ? restoredDeployment : activeDeployment, version };
          writes.push(version === offVersion ? 'restore' : 'allocate');
          fail(writes.at(-1));
          return wrap({});
        }
        const target = p.includes('/nntune-stream/') ? plan.stream : api;
        return wrap({ deployments: [{ id: target.id, strategy: 'percentage',
          versions: [{ version_id: target.version, percentage: 100 }] }] });
      }
      if (p.endsWith('/settings')) return wrap({ observability: { redact_query_string: true } });
      if (p.endsWith('/schedules')) return wrap({ schedules: [{ cron: fault === 'drift' ? '*/2 * * * *' : '*/5 * * * *' }] });
      if (p.endsWith('/domains')) return wrap([]);
      if (p.endsWith('/apps')) {
        if (method === 'POST') {
          assert.equal(publicEdge, false);
          assert.deepEqual(JSON.parse(body), { name: tag, type: 'self_hosted', domain: DOMAIN + '/rest/*' });
          restApp = { id: restAppId, ...JSON.parse(body) };
          writes.push('access-app');
          fail('access-app');
          return wrap(restApp);
        }
        return wrap(restApp ? [app, restApp] : [app]);
      }
      if (p.endsWith('/apps/' + appId)) return wrap(app);
      if (p.endsWith('/apps/' + restAppId)) {
        if (method === 'DELETE') {
          restApp = undefined;
          restPolicy = undefined;
          writes.push('access-close');
          fail('access-close');
          return wrap({});
        }
        return wrap(restApp);
      }
      if (p.endsWith('/apps/' + restAppId + '/policies')) {
        if (method === 'POST') {
          assert.deepEqual(JSON.parse(body), { name: tag, decision: 'bypass', precedence: 1,
            include: [{ everyone: {} }], exclude: [], require: [] });
          restPolicy = { id: policyId, reusable: false, ...JSON.parse(body) };
          writes.push('access-policy');
          fail('access-policy');
          return wrap(restPolicy);
        }
        return wrap(restPolicy ? [{ ...restPolicy, reusable: fault === 'policy-drift' ? undefined : restPolicy.reusable }] : []);
      }
      if (p.endsWith('/policies')) return wrap(publicEdge ? [policy] : []);
      if (p.endsWith('/workers/workers')) return wrap([{ name: 'nntune-api', id: 'b'.repeat(32) }]);
      if (p.endsWith('/versions')) return wrap({
        items: [{ id: latest, metadata: { created_on: '2026-12-05T18:57:00Z' } }],
      });
      if (p.endsWith('/versions/latest')) {
        assert.equal(method, 'PATCH');
        assert.equal(p, '/client/v4/accounts/' + account + '/workers/workers/nntune-api/versions/latest');
        const payload = JSON.parse(body);
        assert.equal(options.headers['Content-Type'], 'application/merge-patch+json');
        if (payload.env.SUBSONIC_INDEX_PEPPER === null) {
          assert.equal(payload.env.SUBSONIC_REST_ENABLED, null);
          assert.equal(payload.annotations['workers/tag'], tag + '-off');
          if (fault !== 'scrub-no-effect') latest = scrubbed;
          writes.push('scrub');
          fail('scrub');
          return wrap({ id: scrubbed });
        }
        assert.equal(payload.env.SUBSONIC_INDEX_PEPPER.text, members.pepper);
        tag = payload.annotations['workers/tag'];
        latest = candidate;
        writes.push('clone');
        fail('clone');
        return wrap({ id: candidate });
      }
      if (p.includes('/versions/')) {
        const id = p.split('/').at(-1);
        assert.ok([offVersion, candidate, scrubbed].includes(id));
        if (searchParams.has('include')) {
          const wrong = fault === 'module' && id === candidate;
          return wrap({ id, modules: [{ name: 'worker.mjs', content_base64: wrong ? 'BA' : 'AA' }] });
        }
        const bindings = id === candidate || fault === 'foreign-scrub' && id === scrubbed
          ? [...apiBindings, ...['SUBSONIC_REST_ENABLED', 'SUBSONIC_INDEX_PEPPER'].map(name => ({ name, type: 'secret_text' }))]
          : apiBindings;
        const annotation = id === candidate ? (fault === 'foreign-clone' ? 'foreign' : tag) :
          id === scrubbed ? (tag ? tag + '-off' : 'foreign') : undefined;
        return wrap({ id, resources: { bindings }, annotations: { 'workers/tag': annotation } });
      }
    }
    assert.ok([DOMAIN, 'www.' + DOMAIN].includes(hostname));
    assert.equal(options.redirect, 'manual');
    const access = options.headers?.['CF-Access-Client-Id'];
    if (access) {
      assert.equal(access, 'fixture-access-id');
      assert.equal(options.headers['CF-Access-Client-Secret'], 'fixture-access-secret');
    }
    if (fault === 'off-leak' && p === '/rest/ping.view' && !route) return subsonic('ok');
    if (fault === 'neighbor-leak' && restPolicy && p === '/rest%2Fping.view') return subsonic('ok');
    if (!publicEdge && !access && !(restPolicy && p.startsWith('/rest/'))) return wall();
    if (p === '/') return new Response(null);
    if (p === '/healthz') return Response.json({ ok: true, build_sha: fault === 'drift' ? '0'.repeat(40) : build });
    if (p === '/v1/auth/passkey/register/start') return Response.json({ code: 'invalid_invite' }, { status: 401 });
    if (p.startsWith('/v1/subsonic-credentials')) {
      if (!options.headers.Cookie) return Response.json({}, { status: 401 });
      assert.equal(options.headers.Cookie, '__Host-nntune-session=' + members.cookie);
      if (method === 'POST') {
        assert.equal(JSON.parse(body).label, tag);
        row = { id: credential, label: tag, revoked_at: null };
        writes.push('mint');
        fail('mint');
        return Response.json({ id: credential, api_key: members.key }, { status: 201, headers: privateHeaders });
      }
      if (method === 'DELETE') {
        assert.ok(p.endsWith(credential));
        row.revoked_at = now;
        writes.push('revoke');
        fail('revoke');
        return Response.json({ ok: true }, { headers: privateHeaders });
      }
      return Response.json({ credentials: row ? [row] : [] }, { headers: privateHeaders });
    }
    assert.ok(p.startsWith('/rest/'));
    assert.equal(options.headers?.Cookie, undefined);
    if (!route) return new Response('unrouted', { status: 404 });
    if (!body?.has('apiKey')) return subsonic('failed', 40);
    if (body.get('apiKey') !== members.key || row?.revoked_at) return subsonic('failed', 44);
    if (p === '/rest/stream.view') {
      fail('stream');
      assert.equal(body.get('id'), track);
      assert.equal(options.headers.Range, 'bytes=0-4095');
      return new Response(audio, { status: 206, headers: { ...privateHeaders,
        'Content-Range': 'bytes 0-4095/8192', 'Content-Type': 'audio/flac' } });
    }
    return subsonic('ok');
  }
  async function phase(name) {
    const raw = JSON.stringify(thisPlan);
    return run({ ...productionEnv, SUBSONIC_PHASE: name, PRODUCTION_SUBSONIC_MODE: name,
      PRODUCTION_SUBSONIC_PLAN: raw, PRODUCTION_SUBSONIC_PLAN_SHA256: sha256(raw),
    }, { request, log: row => evidence.push(row) });
  }
  const ordinaryApi = mode => featureArm(mode, { ...productionEnv, CLOUDFLARE_API_TOKEN: 'edge-test',
    DEPLOY_SHA: build, ACCEPTED_SHA: build, ACCEPTED_MODE: 'api-arm', PHASE: 'api-arm', PRODUCTION_API_HYPERDRIVE_ID: zone,
  }, { api: cloudflare('edge-test', request) });
  return { phase, ordinaryApi, writes, evidence, isOff: () => api.version === offVersion && !route &&
    latest !== candidate && !restApp && !restPolicy && (!row || row.revoked_at !== null),
  isRedacted: () => !Object.values(members).some(value => JSON.stringify(evidence).includes(value)) };
}
