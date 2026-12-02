import assert from 'node:assert/strict';
import test from 'node:test';
import worker from './worker.mjs';
import { fenceReplacement, relayConfig, verifyReplacement } from './release.mjs';

const bearer = 'a'.repeat(64);
const owner = 'owner@example.invalid';
const sha = '1'.repeat(40);
const token = 'A'.repeat(43);
const payload = { to: owner, token, magic_link: 'https://nntune.com/auth/magic?token=' + token };

function request(path = '/send', { method = 'POST', auth = bearer, body = payload } = {}) {
  const headers = { 'Content-Type': 'application/json' };
  if (auth) headers.Authorization = 'Bearer ' + auth;
  return new Request('https://relay.example.invalid' + path, {
    method, headers, ...(method === 'POST' ? { body: JSON.stringify(body) } : {}),
  });
}

test('only an authenticated owner request delivers the exact sign-in message', async () => {
  const sent = [];
  const env = {
    MAIL_RELAY_RECIPIENT: owner, MAIL_RELAY_BEARER: bearer, BUILD_SHA: sha,
    EMAIL: { async send(message) { sent.push(message); return { messageId: 'synthetic' }; } },
  };
  for (const [options, status] of [
    [{ auth: '' }, 401],
    [{ auth: 'b'.repeat(64) }, 401],
    [{ body: { ...payload, to: 'outsider@example.invalid' } }, 403],
    [{ body: { ...payload, magic_link: 'https://elsewhere.invalid/auth/magic?token=' + token } }, 400],
    [{ body: { ...payload, token: 'B'.repeat(43) } }, 400],
    [{ body: { ...payload, to: 'x'.repeat(1500) } }, 400],
    [{ method: 'GET' }, 405],
  ]) {
    assert.equal((await worker.fetch(request('/send', options), env)).status, status);
  }
  assert.equal((await worker.fetch(request('/send?token=forbidden'), env)).status, 404);
  assert.equal(sent.length, 0);

  const response = await worker.fetch(request(), env);
  assert.equal(response.status, 204);
  assert.equal(response.headers.get('cache-control'), 'no-store');
  assert.deepEqual(sent, [{
    from: 'sign-in@notify.nntune.com', to: owner, subject: 'Sign in to NNTune',
    text: `Sign in using this link:\n${payload.magic_link}\n\nOr enter this code in NNTune:\n${token}\n`,
  }]);
});

test('health is authenticated and staging has no send path', async () => {
  const env = { MAIL_RELAY_RECIPIENT: owner, MAIL_RELAY_BEARER: bearer, BUILD_SHA: sha };
  let response = await worker.fetch(request('/healthz', { method: 'GET', auth: '' }), env);
  assert.equal(response.status, 401);
  assert.equal(response.headers.get('x-build-sha'), null);
  response = await worker.fetch(request('/healthz', { method: 'GET' }), env);
  assert.equal(response.status, 204);
  assert.equal(response.headers.get('x-build-sha'), sha);
  assert.equal(response.headers.get('x-mail-binding'), 'absent');
  assert.equal((await worker.fetch(request(), env)).status, 503);
  env.EMAIL = { async send() { throw new Error('synthetic provider refusal'); } };
  response = await worker.fetch(request(), env);
  assert.equal(response.status, 502);
  assert.equal(await response.text(), '');
});

test('relay deployment has distinct targets and a fixed production recipient', () => {
  const input = { account: 'a'.repeat(32), sha };
  const prod = relayConfig({ ...input, production: true, recipient: owner });
  const staging = relayConfig({ ...input, production: false, recipient: 'no-delivery@example.invalid' });
  assert.notEqual(prod.name, staging.name);
  assert.equal(prod.main, staging.main);
  assert.equal(prod.preview_urls, false);
  assert.equal(prod.observability.enabled, false);
  assert.deepEqual(prod.send_email, [{ name: 'EMAIL', destination_address: owner }]);
  assert.equal(staging.send_email, undefined);
  assert.throws(() => relayConfig({ ...input, production: false, recipient: owner }), /recipient differs/);
});

test('relay replacement requires the exact fenced owner-only version', async () => {
  const account = 'a'.repeat(32);
  const pin = { worker_id: 'b'.repeat(32), deployment_id: '00000000-0000-4000-8000-000000000001',
    version_id: '00000000-0000-4000-8000-000000000002', build_sha: '3'.repeat(40) };
  const worker = { name: 'nntune-mail-relay', id: pin.worker_id, references: { domains: [] } };
  const prefix = `/accounts/${account}/workers/scripts/${worker.name}`;
  const fixtures = new Map([
    [prefix + '/subdomain', { enabled: false, previews_enabled: false }],
    [prefix + '/deployments', { deployments: [{ id: pin.deployment_id, strategy: 'percentage',
      versions: [{ version_id: pin.version_id, percentage: 100 }] }] }],
    [prefix + '/versions/' + pin.version_id, { id: pin.version_id, resources: { bindings: [
      { name: 'BUILD_SHA', text: pin.build_sha },
      { name: 'MAIL_RELAY_BEARER', type: 'secret_text' },
      { name: 'MAIL_RELAY_RECIPIENT', type: 'secret_text' },
      { name: 'EMAIL', type: 'send_email', destination_address: owner },
    ] } }],
  ]);
  const api = async path => {
    assert.ok(fixtures.has(path));
    return { result: fixtures.get(path) };
  };
  const raw = JSON.stringify(pin);
  await verifyReplacement(api, account, [], '', sha, owner);
  await assert.rejects(verifyReplacement(api, account, [worker], '', sha, owner), /already exists/);
  await verifyReplacement(api, account, [worker], raw, sha, owner);
  await assert.rejects(verifyReplacement(api, account, [{ ...worker, id: 'c'.repeat(32) }], raw, sha, owner),
    /Worker differs/);
  await assert.rejects(verifyReplacement(api, account, [worker], raw, sha, 'other@example.invalid'),
    /binding identity differs/);
  await assert.rejects(verifyReplacement(api, account, [worker], raw, pin.build_sha, owner), /pin differs/);
  fixtures.get(prefix + '/subdomain').enabled = true;
  await assert.rejects(verifyReplacement(api, account, [worker], raw, sha, owner), /endpoint not pinned/);
});

test('failed relay replacement fences only the prepared Worker and verifies the result', async () => {
  const account = 'a'.repeat(32);
  const workerId = 'b'.repeat(32);
  const rawPin = JSON.stringify({ worker_id: workerId,
    deployment_id: '00000000-0000-4000-8000-000000000001',
    version_id: '00000000-0000-4000-8000-000000000002', build_sha: '3'.repeat(40) });
  const intent = { account, sha, workerId };
  const worker = { name: 'nntune-mail-relay', id: workerId };
  const base = `/accounts/${account}/workers`;
  const path = base + '/scripts/nntune-mail-relay/subdomain';
  const disabled = { enabled: false, previews_enabled: false };
  const enabled = { enabled: true, previews_enabled: false };
  const writes = [];
  let liveWorker = worker;
  let edge = enabled;
  let applyWrite = true;
  const api = async (target, method = 'GET', body) => {
    if (method === 'POST') {
      writes.push({ target, body });
      if (applyWrite) edge = body;
      return { result: edge };
    }
    assert.equal(method, 'GET');
    if (target === base + '/workers?per_page=50&page=1') return { result: [liveWorker] };
    assert.equal(target, path);
    return { result: edge };
  };

  await assert.rejects(fenceReplacement(api, account, sha, rawPin, undefined), /intent differs/);
  await assert.rejects(fenceReplacement(api, account, sha, rawPin, { ...intent, sha: '4'.repeat(40) }),
    /intent differs/);
  liveWorker = { ...worker, id: 'c'.repeat(32) };
  await assert.rejects(fenceReplacement(api, account, sha, rawPin, intent), /Worker differs/);
  assert.deepEqual(writes, []);

  liveWorker = worker;
  await fenceReplacement(api, account, sha, rawPin, intent);
  assert.deepEqual(writes, [{ target: path, body: disabled }]);
  await fenceReplacement(api, account, sha, rawPin, intent);
  assert.equal(writes.length, 1);

  edge = enabled;
  applyWrite = false;
  await assert.rejects(fenceReplacement(api, account, sha, rawPin, intent), /could not be verified/);
  assert.deepEqual(writes[1], { target: path, body: disabled });
});
