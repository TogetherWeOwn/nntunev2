'use strict';

const assert = require('node:assert/strict');
const { test } = require('node:test');
const { fulfilment_download_test: pull } = require(process.env.STAGING_BODY_WASM_JS);
const url = 'https://source.example.test/files/01-01.flac?sig=synthetic';

function serve(t, status, chunks, opts = {}) {
  const seen = {};
  seen.fetch = t.mock.method(globalThis, 'fetch', async (request, init) => {
    assert.deepEqual([request.url, request.redirect], [url, 'manual']);
    assert.equal(request.headers.get('authorization'), 'Bearer synthetic-key');
    seen.signal = init.signal;
    const start = (c) => { chunks.forEach((n) => c.enqueue(new Uint8Array(n))); if (!opts.stall) c.close(); };
    return new Response(new ReadableStream({ start }), { status, headers: opts.headers });
  });
  return seen;
}

test('a redirect is refused after one fetch and never followed', async (t) => {
  const seen = serve(t, 302, [], { headers: { location: 'https://other.example.test/' } });
  assert.equal(await pull(url, 5_000, 4), 'error:download_redirect:false');
  assert.equal(seen.fetch.mock.callCount(), 1);
});

test('statuses map to fixed codes', async (t) => {
  for (const [status, code, retry] of [[307, 'download_redirect', false],
    [401, 'download_unauthorized', false], [403, 'download_forbidden', true], [404, 'link_gone', true],
    [410, 'link_gone', true], [429, 'download_unavailable', true], [503, 'download_unavailable', true],
    [202, 'download_refused', false], [206, 'download_refused', false]]) {
    serve(t, status, []);
    assert.equal(await pull(url, 5_000, 4), `error:${code}:${retry}`, `${status}`);
    t.mock.restoreAll();
  }
});

test('a fetch that never answers times out and aborts', async (t) => {
  let signal;
  t.mock.method(globalThis, 'fetch', (_request, init) => { signal = init.signal; return new Promise(() => {}); });
  assert.equal(await pull(url, 50, 1), 'error:download_unavailable:true');
  assert.equal(signal.aborted, true);
});

test('a 200 streams its whole body to a clean end', async (t) => {
  serve(t, 200, [8, 16]);
  assert.equal(await pull(url, 5_000, 8), 'body:24:end');
});

test('a body that stalls, or is dropped part way, aborts the fetch', async (t) => {
  for (const [ms, take, want] of [[50, 8, 'body:8:error'], [5_000, 1, 'body:8:open']]) {
    const seen = serve(t, 200, [8], { stall: true });
    assert.equal(await pull(url, ms, take), want);
    assert.equal(seen.signal.aborted, true);
    t.mock.restoreAll();
  }
});
