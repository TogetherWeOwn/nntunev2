'use strict';

const assert = require('node:assert/strict');
const { test } = require('node:test');
const { fulfilment_download_test: pull } = require(process.env.STAGING_BODY_WASM_JS);
const url = 'https://source.example.test/files/01-01.flac?sig=synthetic';

function serve(t, status, chunks, opts = {}) {
  const seen = { signal: undefined };
  seen.fetch = t.mock.method(globalThis, 'fetch', async (request, init) => {
    assert.deepEqual([request.url, request.redirect], [url, 'manual']);
    assert.equal(request.headers.get('authorization'), 'Bearer synthetic-key');
    seen.signal = init.signal;
    const body = new ReadableStream({
      start: (c) => { chunks.forEach((n) => c.enqueue(new Uint8Array(n))); if (!opts.stall) c.close(); },
    });
    return new Response(body, { status, headers: opts.headers });
  });
  return seen;
}

test('a redirect is refused after one fetch and never followed', async (t) => {
  const seen = serve(t, 302, [], { headers: { location: 'https://other.example.test/' } });
  assert.equal(await pull(url, 5_000, 4), 'error:download_redirect');
  assert.equal(seen.fetch.mock.callCount(), 1);
});

test('statuses map to fixed codes', async (t) => {
  for (const [status, code] of [[307, 'download_redirect'], [401, 'download_unauthorized'],
    [403, 'download_forbidden'], [404, 'link_gone'], [410, 'link_gone'], [429, 'download_unavailable'],
    [503, 'download_unavailable'], [202, 'download_refused'], [206, 'download_refused']]) {
    serve(t, status, []);
    assert.equal(await pull(url, 5_000, 4), `error:${code}`, `${status}`);
    t.mock.restoreAll();
  }
});

test('a 200 streams its whole body to a clean end', async (t) => {
  serve(t, 200, [8, 16]);
  assert.equal(await pull(url, 5_000, 8), 'body:24:end');
});

test('a body that stalls ends with an error and aborts the fetch', async (t) => {
  const seen = serve(t, 200, [8], { stall: true });
  assert.equal(await pull(url, 50, 8), 'body:8:error');
  assert.equal(seen.signal.aborted, true);
});

test('dropping the body part way aborts the fetch', async (t) => {
  const seen = serve(t, 200, [8, 8], { stall: true });
  assert.equal(await pull(url, 5_000, 1), 'body:8:open');
  assert.equal(seen.signal.aborted, true);
});
