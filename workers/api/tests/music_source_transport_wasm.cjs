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
  assert.equal(await send(url, 5_000), 'status:302:0:-');
  assert.equal(fetch.mock.callCount(), 1);
});

test('stops one byte past the cap, keeps headers and aborts a body that never ends', async (t) => {
  let signal;
  t.mock.method(globalThis, 'fetch', async (_request, init) => {
    signal = init.signal;
    // Never closes: a reader that drained the stream would time out.
    const body = new ReadableStream({ start: (c) => { c.enqueue(new Uint8Array(CAP)); c.enqueue(new Uint8Array(64)); } });
    return new Response(body, { status: 429, headers: { 'retry-after': '120' } });
  });
  assert.equal(await send(url, 5_000), `status:429:${CAP + 1}:120`);
  assert.equal(signal.aborted, true);
});

test('a body that stalls below the cap times out and aborts the request', async (t) => {
  let signal;
  t.mock.method(globalThis, 'fetch', async (_request, init) => {
    signal = init.signal;
    assert.equal(signal.aborted, false);
    const body = new ReadableStream({ start: (controller) => controller.enqueue(new Uint8Array(8)) });
    return new Response(body, { status: 200 });
  });
  assert.equal(await send(url, 50), 'error:Timeout');
  assert.equal(signal.aborted, true);
});
