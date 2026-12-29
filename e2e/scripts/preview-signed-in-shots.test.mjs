import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync, truncateSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { timingSafeEqual } from 'node:crypto';
import gateway from '../../.github/scripts/test_site_gateway.mjs';

import { KEY_HEADER, deriveKey, keyedOrigins, mint, previewOrigin, redactor, scopeKey, verifyArtifact } from './preview-signed-in-shots.mjs';

// A public test vector from a fake seed; deploy_test_site.py computes the same value in Python.
const SEED = 'A'.repeat(43);
const SHA = 'a'.repeat(40);
const PNG = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), Buffer.from('pixels')]);

test('derives the gateway key the deploy script derives', () => {
  assert.equal(deriveKey(SEED, '8', SHA), 'c81da40622b868e465d7f78b4f7652475a873afb3a1');
  assert.equal(deriveKey(SEED, '8', 'b'.repeat(40), true), '4efacfef15d98840332687e5391f57c7c03191d6314');
  assert.throws(() => deriveKey('short', '8', SHA), /invalid seed/);
  assert.throws(() => deriveKey(SEED, '8', 'main'), /invalid seed/);
});

test('only builds workers.dev preview origins', () => {
  assert.equal(previewOrigin('8', 'nntune'), 'https://ts-nntunev2-pr8-web.nntune.workers.dev');
  assert.deepEqual(keyedOrigins('8', 'nntune'), [
    'https://ts-nntunev2-pr8-web.nntune.workers.dev', 'https://ts-nntunev2-pr8-app.nntune.workers.dev']);
  assert.throws(() => previewOrigin('8', 'nntune.com'), /invalid/);
  assert.throws(() => keyedOrigins('../8', 'nntune'), /invalid/);
});

test('redacts the seed, key and session from any text', () => {
  const key = deriveKey(SEED, '8', SHA);
  const say = redactor(SEED, key, 'session-value');
  assert.equal(say(`failed for ${key} with session-value and ${SEED}`), 'failed for [redacted] with [redacted] and [redacted]');
  assert.equal(redactor('', undefined)('unchanged'), 'unchanged');
});

test('mint sends the key to the preview only and returns just the session', async () => {
  const seen = [];
  const session = await mint('https://preview.invalid', 'key', async (url, init) => {
    seen.push([url, init.headers[KEY_HEADER], JSON.parse(init.body).email]);
    return { status: 201, json: async () => ({ email: 'x', session: 's' }) };
  });
  assert.equal(session, 's');
  assert.equal(seen[0][0], 'https://preview.invalid/api/test-accounts');
  assert.equal(seen[0][1], 'key');
  assert.match(seen[0][2], /^shots-[0-9a-f]{12}@example\.test$/);
  await assert.rejects(mint('https://preview.invalid', 'key', async () => ({ status: 404 })), /HTTP 404/);
});

test('the key goes to this preview\'s origins and to no other request', async () => {
  const origins = keyedOrigins('8', 'nntune');
  let handler;
  await scopeKey({ route: async (_pattern, run) => { handler = run; } }, { key: 'K', origins });
  const send = (url) => {
    const calls = [];
    handler({ request: () => ({ url: () => url, headers: () => ({ accept: '*/*' }) }), continue: (opts) => calls.push(opts) });
    assert.equal(calls.length, 1);
    return calls[0];
  };
  for (const url of [`${origins[0]}/artist/x`, `${origins[1]}/healthz`]) {
    assert.equal(send(url).headers[KEY_HEADER], 'K');
    assert.equal(send(url).headers.accept, '*/*');
  }
  for (const url of [
    'https://cloudflareinsights.com/beacon.min.js', 'https://fonts.googleapis.com/css',
    'https://ts-nntunev2-pr8-web.nntune.workers.dev.evil.test/x', 'https://evil.test/ts-nntunev2-pr8-web.nntune.workers.dev',
    'https://ts-nntunev2-pr80-web.nntune.workers.dev/x', 'https://ts-nntunev2-pr8-web.other.workers.dev/x',
    'http://ts-nntunev2-pr8-web.nntune.workers.dev/x', 'https://ts-nntunev2-pr8-web.nntune.workers.dev@evil.test/x',
    'data:text/html,hi', 'not a url',
  ]) {
    assert.equal(send(url), undefined, url);
  }
});

test('an artifact holds only PNG screenshots and a pass/fail list, free of secrets', () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'proof-'));
  const write = (name, data) => writeFileSync(path.join(dir, name), data);
  try {
    write('01-artist.png', PNG);
    write('results.txt', 'PASS editions-collapse\nFAIL grid-view\n');
    assert.deepEqual(verifyArtifact(dir, ['key-value', 'session-value']), []);
    for (const bad of ['network.har', 'trace.zip', 'state.json', 'cookies.txt', 'headers.json', 'notes.txt', 'fake.png.har']) write(bad, PNG);
    write('not-a-png.png', 'plain text');
    mkdirSync(path.join(dir, 'nested'));
    assert.equal(verifyArtifact(dir, []).length, 9);
    rmSync(dir, { recursive: true });
    mkdirSync(dir);
    write('01.png', Buffer.concat([PNG, Buffer.from('session-value')]));
    write('results.txt', 'PASS ok key-value\n');
    assert.deepEqual(verifyArtifact(dir, ['key-value', 'session-value']).sort(),
      ['01.png: contains a secret', 'results.txt: contains a secret', 'results.txt: not a pass/fail list']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('an oversized or unreadable artifact is refused, never skipped', () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'artifact-oversize-'));
  try {
    writeFileSync(path.join(dir, 'big.png'), PNG);
    truncateSync(path.join(dir, 'big.png'), 21 * 1024 * 1024);
    assert.deepEqual(verifyArtifact(dir, []), ['big.png: too large']);
    assert.deepEqual(verifyArtifact(path.join(dir, 'missing'), []), ['unreadable artifact directory']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the preview gateway separates automated plan writes from owner edits', async (t) => {
  // Workers supplies timingSafeEqual on subtle. Node supplies it on node:crypto.
  Object.defineProperty(crypto.subtle, 'timingSafeEqual', { value: timingSafeEqual, configurable: true });
  t.after(() => { delete crypto.subtle.timingSafeEqual; });
  const site = deriveKey(SEED, '8', SHA);
  const proof = deriveKey(SEED, '8', SHA, true);
  const sent = [];
  const env = {
    TEST_SITE_KEY: site, TEST_PROOF_KEY: proof,
    APP: { async fetch(request) {
      assert.equal(request.headers.has(KEY_HEADER), false);
      sent.push({ method: request.method, path: new URL(request.url).pathname, body: await request.text() });
      return Response.json({ plans: ['plus', 'pro', 'max'].map(plan_id => ({ plan_id })) });
    } }
  };
  const body = JSON.stringify({ max_concurrent_streams: 2, expected: 4 });
  const call = (key, plan) => gateway.fetch(new Request('https://preview.invalid/v1/admin/plan-streams' +
    (plan ? '/' + plan : ''), {
      method: plan ? 'PUT' : 'GET', headers: { [KEY_HEADER]: key, 'Content-Type': 'application/json' },
      body: plan ? body : undefined
    }), env);
  assert.equal((await call('0'.repeat(43))).status, 404);
  assert.equal((await call(site, 'pro')).status, 404);
  assert.equal((await call(proof, 'plus')).status, 404);
  assert.equal((await call(proof, 'max')).status, 404);
  assert.deepEqual(sent, []);
  for (const [key, ids] of [[site, ['plus', 'max']], [proof, ['pro']]]) {
    const { plans } = await (await call(key)).json();
    assert.deepEqual(plans.map(row => row.plan_id), ids);
    assert.deepEqual(sent.splice(0), [{ method: 'GET', path: '/v1/admin/plan-streams', body: '' }]);
    for (const id of ids) {
      assert.equal((await call(key, id)).status, 200);
      assert.deepEqual(sent.splice(0), [{ method: 'PUT', path: `/v1/admin/plan-streams/${id}`, body }]);
    }
  }
});
