import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deliver, webhookEndpoint } from '../runtime.mjs';
import { response } from './runtime-harness.mjs';

const WEBHOOK = 'https://discord.com/api/webhooks/123/synthetic-local-only';

test('only an exact Discord webhook URL is a delivery endpoint', () => {
  assert.equal(webhookEndpoint(WEBHOOK), WEBHOOK);
  for (const value of [
    undefined, '', 'not a URL',
    'http://discord.com/api/webhooks/123/synthetic-local-only',
    'https://discord.com.evil.invalid/api/webhooks/123/synthetic-local-only',
    'https://evil-discord.com/api/webhooks/123/synthetic-local-only',
    'https://canary@discord.com/api/webhooks/123/synthetic-local-only',
    'https://discord.com:8443/api/webhooks/123/synthetic-local-only',
    `${WEBHOOK}?wait=true`,
    `${WEBHOOK}#fragment`,
    'https://discord.com/api/webhooks/not-numeric/synthetic-local-only',
    'https://discord.com/api/webhooks/123/',
    `${WEBHOOK}/extra`,
  ]) {
    assert.equal(webhookEndpoint(value), null, String(value));
  }
});

for (const [status, location] of [
  [301, 'https://redirect.example.invalid/collect'],
  [302, 'https://discord.com/api/webhooks/456/synthetic-other-target'],
  [303, '/redirect-target'],
  [307, 'http://redirect.example.invalid/collect'],
  [308, 'https://redirect.example.invalid/permanent'],
]) {
  test(`HTTP ${status} with Location is not followed and its body is cancelled`, async (t) => {
    const reply = response(status, { Location: location });
    const fetch = t.mock.method(globalThis, 'fetch', async () => reply.value);
    assert.equal(await deliver(WEBHOOK, { content: 'synthetic' }), false);
    assert.equal(fetch.mock.callCount(), 1);
    assert.equal(fetch.mock.calls[0].arguments[1].redirect, 'manual');
    assert.equal(reply.audit.cancelled, true);
  });
}

test('a hung delivery is aborted at 5000ms and reports failure without retrying', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const fetch = t.mock.method(globalThis, 'fetch', (_url, init) => new Promise((_resolve, reject) => {
    init.signal.addEventListener('abort', () => reject(new Error('aborted')), { once: true });
  }));
  const accepted = deliver(WEBHOOK, { content: 'synthetic' });
  const { signal } = fetch.mock.calls[0].arguments[1];
  t.mock.timers.tick(4999);
  assert.equal(signal.aborted, false);
  t.mock.timers.tick(1);
  assert.equal(signal.aborted, true);
  assert.equal(await accepted, false);
  assert.equal(fetch.mock.callCount(), 1);
});
