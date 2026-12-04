import assert from 'node:assert/strict';
import test from 'node:test';
import { verifyInviteRequired, verifyMemberBoundary, verifyPublicHomes } from '../bin/production-public-smoke.mjs';
import { openPublicEdge } from './production-public-edge.mjs';

const apex = 'https://nntune.com';
const www = 'https://www.nntune.com';

test('both homes require direct anonymous 2xx responses', async () => {
  const seen = [];
  await verifyPublicHomes(async (url, init) => {
    seen.push(url);
    assert.equal(init.redirect, 'manual');
    assert.equal(init.method, 'HEAD');
    assert.equal(init.headers, undefined);
    return new Response(null);
  });
  assert.deepEqual(seen, [apex + '/', www + '/']);
  for (const [status, location, message] of [
    [302, 'https://fixture.cloudflareaccess.com/login?private=redact', /Cloudflare Access redirect/],
    [301, apex, /expected 2xx, got 301/],
    [503, '', /expected 2xx, got 503/],
  ]) {
    await assert.rejects(verifyPublicHomes(async (url) => new Response(null, {
      status: url.startsWith(www) ? status : 200, headers: { location: url.startsWith(www) ? location : '' },
    })), error => message.test(error.message) && !error.message.includes('private='));
  }
});

test('app denial requires a same-origin login redirect and an API JSON 401', async () => {
  const request = async (url, init) => {
    assert.equal(init.redirect, 'manual');
    assert.equal(init.headers['CF-Access-Client-Id'], undefined);
    return new URL(url).pathname.startsWith('/v1/') || url === apex + '/api/library'
      ? Response.json({}, { status: 401 })
      : new Response(null, { status: 303, headers: { location: '/login' } });
  };
  await verifyMemberBoundary({ request });
  await assert.rejects(verifyMemberBoundary({ request: async () => new Response(null, {
    status: 303, headers: { location: 'https://fixture.cloudflareaccess.com/login' },
  }) }), /expected an app sign-in redirect/);
  await assert.rejects(verifyMemberBoundary({ request: async (url, init) => url.endsWith('/v1/library')
    ? new Response('edge refusal', { status: 401 }) : request(url, init) }), /expected app HTTP 401/);
});

test('invite preflight sends no code and requires the app denial code', async () => {
  await verifyInviteRequired({ request: async (url, init) => {
    assert.equal(url, apex + '/v1/auth/passkey/register/start');
    assert.equal(init.method, 'POST');
    assert.deepEqual(Object.keys(JSON.parse(init.body)), ['email']);
    return Response.json({ code: 'invalid_invite' }, { status: 401 });
  } });
  await assert.rejects(verifyInviteRequired({ request: async () => Response.json({}, { status: 401 }) }),
    /did not return invalid_invite/);
});

const env = { CLOUDFLARE_ACCOUNT_ID: 'a'.repeat(32), PRODUCTION_ZONE_ID: 'b'.repeat(32), DEPLOY_SHA: 'c'.repeat(40),
  PRODUCTION_ACCESS_CLIENT_ID: 'fixture-id', PRODUCTION_ACCESS_CLIENT_SECRET: 'fixture-secret' };
const uuid = '11111111-1111-4111-8111-111111111111';
const app = { id: uuid, name: 'NNTune personal production', type: 'self_hosted', domain: 'nntune.com' };
const policy = { name: 'Fixture', precedence: 1, decision: 'allow', include: [], exclude: [], require: [], reusable: false };

function provider({ publicFailure = false, invites = 'true' } = {}) {
  const writes = [];
  let apps = [app];
  let routes = [];
  let dns = [];
  const ok = result => ({ result });
  const edge = async (path, method = 'GET', body) => {
    if (method !== 'GET') writes.push([method, path.split('?')[0]]);
    if (path === '/zones/' + env.PRODUCTION_ZONE_ID) {
      return ok({ id: env.PRODUCTION_ZONE_ID, name: 'nntune.com', status: 'active', account: { id: env.CLOUDFLARE_ACCOUNT_ID } });
    }
    if (path.includes('/access/apps')) {
      if (path.includes('/policies')) return ok([policy]);
      if (method === 'DELETE') apps = [];
      if (method === 'POST') {
        assert.deepEqual(body.policies[0], Object.fromEntries(Object.entries(policy).filter(([key]) => key !== 'reusable')));
        apps = [{ ...app, id: '22222222-2222-4222-8222-222222222222' }];
      }
      return ok(path.endsWith(uuid) ? app : apps);
    }
    if (path.includes('/workers/routes')) {
      if (method === 'POST') routes = [{ ...body, id: '1'.repeat(32) }];
      if (method === 'DELETE') routes = [];
      return ok(routes);
    }
    if (path.includes('/dns_records')) {
      if (method === 'POST') dns = [{ ...body, id: '2'.repeat(32) }];
      if (method === 'DELETE') dns = [];
      return ok(dns);
    }
    throw new Error('Unexpected fixture request');
  };
  const worker = async (path) => {
    if (path.endsWith('/deployments')) return ok({ deployments: [{ id: uuid, strategy: 'percentage',
      versions: [{ version_id: uuid, percentage: 100 }] }] });
    if (path.endsWith('/subdomain')) return ok({ enabled: false, previews_enabled: false });
    return ok({ resources: { bindings: [{ name: 'BUILD_SHA', text: env.DEPLOY_SHA }, { name: 'INVITES_REQUIRED', text: invites }] } });
  };
  return {
    writes, state: () => [apps.length, dns.length, routes.length], edge, worker, wait: async () => {},
    requireWall: async () => assert.equal(apps.length, 1),
    homes: async () => {
      assert.equal(apps.length, 0);
      if (publicFailure) throw new Error('Injected public smoke failure');
    },
    member: async ({ headers } = {}) => assert.equal(Boolean(headers), apps.length === 1),
    invite: async ({ headers } = {}) => assert.equal(Boolean(headers), apps.length === 1),
    publicWeb: async (origin, options) => {
      assert.equal(origin, apex);
      assert.deepEqual(options, { expectedSha: env.DEPLOY_SHA, expectRum: true });
      return 0;
    },
  };
}

test('cutover verifies the app gates before writing and rolls back a failed public readback', async () => {
  const ready = provider();
  await openPublicEdge({ ...env, EXPECT_RUM: 'true' }, ready);
  assert.deepEqual(ready.state(), [0, 1, 1]);
  const unsafe = provider({ invites: 'false' });
  await assert.rejects(openPublicEdge(env, unsafe), /invite requirement differs/);
  assert.deepEqual(unsafe.writes, []);
  const failed = provider({ publicFailure: true });
  await assert.rejects(openPublicEdge(env, failed), /prior Access app and www state were restored/);
  assert.deepEqual(failed.state(), [1, 0, 0]);
  assert.deepEqual(failed.writes.map(([method]) => method), ['POST', 'POST', 'DELETE', 'POST', 'DELETE', 'DELETE']);
});
