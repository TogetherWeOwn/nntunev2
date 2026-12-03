'use strict';

const assert = require('node:assert/strict');
const { test } = require('node:test');
const { music_source_transport_test: send } = require(process.env.STAGING_BODY_WASM_JS);

const url = 'https://source.example.test/v1/match?isrc=USRC17607839';
const CAP = 1 << 20;

test('a redirect comes back as its status and is never followed', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    assert.equal(request.url, url);
    assert.equal(request.redirect, 'manual');
    assert.equal(request.headers.get('authorization'), 'Bearer synthetic-key');
    return new Response(null, { status: 302, headers: { location: 'https://other.example.test/' } });
  });
  assert.equal(await send(url, 5_000), 'status:302:0');
  assert.equal(fetch.mock.callCount(), 1);
});

test('stops one byte past the cap and aborts a body that never ends', async (t) => {
  let signal;
  t.mock.method(globalThis, 'fetch', async (_request, init) => {
    signal = init.signal;
    const body = new ReadableStream({
      start(controller) {
        controller.enqueue(new Uint8Array(CAP));
        controller.enqueue(new Uint8Array(64));
        // Never closes: a reader that drains the stream would time out.
      },
    });
    return new Response(body, { status: 200 });
  });
  assert.equal(await send(url, 5_000), `status:200:${CAP + 1}`);
  assert.equal(signal.aborted, true);
});

test('a reply that never arrives times out and aborts the request', async (t) => {
  let signal;
  t.mock.method(globalThis, 'fetch', (_request, init) => {
    signal = init.signal;
    return new Promise(() => {});
  });
  assert.equal(await send(url, 50), 'error:Timeout');
  assert.equal(signal.aborted, true);
});
