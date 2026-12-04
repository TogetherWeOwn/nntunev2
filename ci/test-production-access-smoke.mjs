import assert from 'node:assert/strict';
import test from 'node:test';
import { verifyInviteRequired, verifyPublicHomes } from '../bin/production-public-smoke.mjs';
import { productionSmokeAccess, smoke, verifyProductionAccessDenial } from '../bin/smoke.mjs';

const apex = 'https://nntune.com';
const sha = 'a'.repeat(40);
const version = 'nntune-web="12345678-1234-1234-1234-123456789abc"';
const access = { id: 'synthetic-id', secret: 'synthetic-secret' };

function installFetch(t, implementation) {
  const original = globalThis.fetch;
  globalThis.fetch = implementation;
  t.after(() => { globalThis.fetch = original; });
}

test('production smoke denies anonymous access and sends the token only to apex probes', async (t) => {
  const requests = [];
  installFetch(t, (url, init) => {
    requests.push({ url, init });
    if (!init.headers) {
      return Response.redirect('https://team.cloudflareaccess.com/cdn-cgi/access/login/nntune.com');
    }
    const json = {
      '/api/build': { sha },
      '/api/health': { ok: true, version: '1' },
      '/api/ready': { ok: true },
    }[url.pathname];
    return json ? Response.json(json) : new Response('NNTune sign up pricing sign in server');
  });
  assert.equal(await smoke(apex, { versionOverride: version, expectedSha: sha, productionAccess: access, log() {} }), 0);
  assert.equal(requests.length, 8);
  assert.equal(requests[0].url.pathname, '/api/build');
  assert.equal(requests[0].init.headers, undefined);
  for (const { url, init } of requests) {
    assert.equal(url.origin, apex);
    assert.equal(init.redirect, 'manual');
  }
  for (const { init } of requests.slice(1)) {
    assert.deepEqual(init.headers, {
      'Cloudflare-Workers-Version-Overrides': version,
      'CF-Access-Client-Id': access.id,
      'CF-Access-Client-Secret': access.secret,
    });
  }
});

test('an anonymous success or foreign redirect fails before credentials are sent', async (t) => {
  const replies = [
    Response.json({ sha }),
    Response.redirect('https://other.example.test/cdn-cgi/access/login/nntune.com'),
    new Response(null, { status: 403 }),
    new Response(null, { status: 401 }),
  ];
  installFetch(t, (_url, init) => {
    assert.equal(init.headers, undefined);
    return replies.shift();
  });
  await assert.rejects(verifyProductionAccessDenial(apex), /was not denied/);
  await assert.rejects(smoke(apex, { productionAccess: access }), /was not denied/);
  await verifyProductionAccessDenial(apex);
  await assert.rejects(verifyProductionAccessDenial(apex, '/api/library'), /was not denied/);
});

test('missing credentials, malformed credentials and other origins fail before a request', async (t) => {
  let requests = 0;
  installFetch(t, () => { requests += 1; });
  assert.throws(() => productionSmokeAccess({ PRODUCTION_ACCESS_CLIENT_ID: access.id }), /Missing or invalid/);
  await assert.rejects(smoke(apex, { productionAccess: { ...access, secret: 'synthetic\n' } }), /Missing or invalid/);
  await assert.rejects(smoke('https://staging.nntune.com', { productionAccess: access }), /require the production apex/);
  assert.equal(requests, 0);
});

test('public RUM and build smoke uses no Access credential', async (t) => {
  let includeLoader = true;
  installFetch(t, (url, init) => {
    assert.deepEqual(init.headers, {});
    const json = {
      '/api/build': { sha },
      '/api/health': { ok: true, version: '1' },
      '/api/ready': { ok: true },
    }[url.pathname];
    return json ? Response.json(json) : new Response('NNTune sign up pricing sign in server' +
      (includeLoader ? '<script src="/rum-init.js"></script>' : ''));
  });
  const options = { expectedSha: sha, expectRum: true, log() {} };
  assert.equal(await smoke(apex, options), 0);
  includeLoader = false;
  assert.equal(await smoke(apex, options), 4);
});

test('both homes require direct anonymous 2xx responses', async () => {
  const urls = [];
  await verifyPublicHomes(async (url, init) => {
    urls.push(url);
    assert.deepEqual([init.method, init.redirect, init.headers], ['HEAD', 'manual', undefined]);
    return new Response(null);
  });
  assert.deepEqual(urls, ['https://nntune.com/', 'https://www.nntune.com/']);
  for (const status of [301, 302, 503]) {
    await assert.rejects(verifyPublicHomes(async (url) => new Response(null, {
      status: url === urls[1] ? status : 200,
      headers: { location: 'https://fixture.cloudflareaccess.com/login?private=redact' },
    })), error => error.message.endsWith('got ' + status) && !error.message.includes('private='));
  }
});

test('missing invite requires the app denial code', async () => {
  await verifyInviteRequired({ request: async (_url, init) => {
    assert.deepEqual(Object.keys(JSON.parse(init.body)), ['email']);
    return Response.json({ code: 'invalid_invite' }, { status: 401 });
  } });
  await assert.rejects(verifyInviteRequired({ request: async () => Response.json({}, { status: 401 }) }), /invalid_invite/);
});
