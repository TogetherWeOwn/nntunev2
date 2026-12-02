import assert from 'node:assert/strict';
import test from 'node:test';
import worker from './worker.mjs';
import { relayConfig } from './release.mjs';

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
