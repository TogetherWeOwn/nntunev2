import assert from 'node:assert/strict';
import test from 'node:test';

import { deriveKey, mint, previewOrigin, redactor } from './preview-signed-in-shots.mjs';

// A public test vector from a fake seed; deploy_test_site.py computes the same value in Python.
const SEED = 'A'.repeat(43);
const SHA = 'a'.repeat(40);

test('derives the gateway key the deploy script derives', () => {
  assert.equal(deriveKey(SEED, '8', SHA), 'c81da40622b868e465d7f78b4f7652475a873afb3a1');
  assert.throws(() => deriveKey('short', '8', SHA), /invalid seed/);
  assert.throws(() => deriveKey(SEED, '8', 'main'), /invalid seed/);
});

test('only builds a workers.dev preview origin', () => {
  assert.equal(previewOrigin('8', 'nntune'), 'https://ts-nntunev2-pr8-web.nntune.workers.dev');
  assert.throws(() => previewOrigin('8', 'nntune.com'), /invalid/);
  assert.throws(() => previewOrigin('../8', 'nntune'), /invalid/);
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
    seen.push([url, init.headers['x-nntune-test-site-key'], JSON.parse(init.body).email]);
    return { status: 201, json: async () => ({ email: 'x', session: 's' }) };
  });
  assert.equal(session, 's');
  assert.equal(seen[0][0], 'https://preview.invalid/api/test-accounts');
  assert.equal(seen[0][1], 'key');
  assert.match(seen[0][2], /^shots-[0-9a-f]{12}@example\.test$/);
  await assert.rejects(mint('https://preview.invalid', 'key', async () => ({ status: 404 })), /HTTP 404/);
});
