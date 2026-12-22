import assert from 'node:assert/strict';
import test from 'node:test';
import worker from './worker.mjs';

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

function environment(sent = []) {
  return {
    MAIL_RELAY_RECIPIENT: owner, MAIL_RELAY_BEARER: bearer, BUILD_SHA: sha,
    EMAIL: { async send(message) { sent.push(message); return { messageId: 'synthetic' }; } },
  };
}

test('only an authenticated owner request delivers the exact sign-in message', async () => {
  const sent = [];
  const env = environment(sent);
  for (const [options, status] of [
    [{ auth: '' }, 401],
    [{ auth: 'b'.repeat(64) }, 401],
    [{ body: { ...payload, to: 'someone@example.invalid' } }, 403],
    [{ body: { ...payload, magic_link: 'https://evil.example.invalid/?token=' + token } }, 400],
  ]) {
    assert.equal((await worker.fetch(request('/send', options), env)).status, status);
  }
  assert.deepEqual(sent, []);
  assert.equal((await worker.fetch(request(), env)).status, 204);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].to, owner);
  assert.equal(sent[0].from, 'sign-in@notify.nntune.com');
  assert.ok(sent[0].text.includes(payload.magic_link));
});

test('every response carries one support reference that matches its error body', async () => {
  const env = environment();
  const refused = await worker.fetch(request('/healthz', { method: 'GET', auth: '' }), env);
  assert.equal(refused.status, 401);
  const reference = refused.headers.get('x-request-id');
  assert.match(reference, /^[0-9a-f]{16}$/);
  assert.deepEqual(await refused.json(), { request_id: reference });

  const missing = await worker.fetch(request('/nowhere', { method: 'GET', auth: '' }), env);
  assert.equal(missing.status, 404);
  assert.match(missing.headers.get('x-request-id'), /^[0-9a-f]{16}$/);

  const healthy = await worker.fetch(request('/healthz', { method: 'GET' }), env);
  assert.equal(healthy.status, 204);
  assert.match(healthy.headers.get('x-request-id'), /^[0-9a-f]{16}$/);
  assert.notEqual(healthy.headers.get('x-request-id'), reference);
  assert.equal(healthy.headers.get('x-build-sha'), sha);
  assert.equal(healthy.headers.get('x-mail-binding'), 'present');
});

test('the log line carries the same reference and never the recipient or token', async () => {
  const lines = [];
  const original = console.log;
  console.log = line => lines.push(line);
  let response;
  try {
    response = await worker.fetch(request('/send', { auth: '' }), environment());
  } finally {
    console.log = original;
  }
  assert.equal(lines.length, 1);
  assert.equal(lines[0].fields.request_id, response.headers.get('x-request-id'));
  assert.equal(lines[0].fields.status_code, 401);
  const text = JSON.stringify(lines[0]);
  assert.ok(!text.includes(owner) && !text.includes(token) && !text.includes(bearer));
});

test('a missing mail binding refuses delivery instead of claiming success', async () => {
  const env = { ...environment(), EMAIL: undefined };
  assert.equal((await worker.fetch(request(), env)).status, 503);
  assert.equal((await worker.fetch(request('/healthz', { method: 'GET' }), env)).headers.get('x-mail-binding'), 'absent');
});
