'use strict';
// Time to first audio byte for armed private playback, pipelined first byte
// off versus on. Runs the real Stream WASM fetch handler against a disposable
// HTTPS S3 origin and a custody API stub, each with an injected latency.
// Illustrative only: a 17-byte seek, loopback TLS and equal per-service
// delays, not Kofra's transfer sizes, connections or the browser relay.
// Not a test: it prints measurements. Build and environment as in the CI
// "disposable HTTPS" step, then:
//   node workers/stream/tests/fixtures/first_byte_measure.cjs
// FIRST_BYTE_PLAYS (default 40) plays per setting; FIRST_BYTE_SCENARIOS
// (default "0:0,15:60,25:120") lists api_ms:s3_ms latencies with ±25% jitter.
const { createHash, createHmac } = require('node:crypto');
const { once } = require('node:events');
const { readFileSync } = require('node:fs');
const { createServer } = require('node:https');
const { performance } = require('node:perf_hooks');
const { setTimeout: sleep } = require('node:timers/promises');
const { make_s3_fixture, fetch: streamFetch } = require('./s3_stream_wasm.cjs');

const PLAYS = Number(process.env.FIRST_BYTE_PLAYS ?? 40);
const SCENARIOS = (process.env.FIRST_BYTE_SCENARIOS ?? '0:0,15:60,25:120').split(',').map(pair => {
  const values = /^\d+:\d+$/.test(pair) ? pair.split(':').map(Number) : [];
  // Jitter reaches 1.25x. Stream aborts a custody call after 5 s, and Node
  // clamps timers past 2^31 ms to 1 ms.
  if (values.length !== 2 || values[0] > 3_000 || values[1] > 60_000) {
    throw new Error(`scenario ${JSON.stringify(pair)} is not api_ms:s3_ms with api <= 3000 and s3 <= 60000`);
  }
  return values;
});
if (!Number.isInteger(PLAYS) || PLAYS < 1) throw new Error('FIRST_BYTE_PLAYS must be a positive integer');
const hash = value => createHash('sha256').update(value).digest('hex');
const mac = (key, value) => createHmac('sha256', key).update(value).digest();
const jitter = ms => (ms ? sleep(ms * (0.75 + Math.random() / 2)) : Promise.resolve());

// Workers runtime global; length enforcement is out of scope for timing.
globalThis.FixedLengthStream = class FixedLengthStream extends TransformStream { constructor() { super(); } };

async function main() {
  const fixture = make_s3_fixture();
  const plaintext = Buffer.concat([Buffer.alloc(65_534, 'A'), Buffer.from('XYZ')]);
  const grantKey = 'fixture-only-play-grant-key-material';
  const custodyKey = 'fixture-only-transport-authentication-key';
  // A fresh short-lived grant and its custody snapshot per play, as the API issues them.
  function grant() {
    const expires = Math.floor(Date.now() / 1000) + 90;
    const payload = Buffer.from(`member|track|private_1234567890abcdefghijkl|42|${expires}|${hash(plaintext)}`)
      .toString('base64url');
    const bearer = `v4.${payload}.${mac(grantKey, `v4.${payload}`).toString('base64url')}`;
    return { bearer, snapshot: JSON.parse(fixture.custody(bearer, expires)) };
  }
  let current;
  const latency = { api: 0, s3: 0 };
  const calls = { s3: 0, api: 0 };

  const server = createServer({
    key: readFileSync(process.env.S3_FIXTURE_KEY),
    cert: readFileSync(process.env.NODE_EXTRA_CA_CERTS),
  }, async (req, res) => {
    calls.s3 += 1;
    const page = req.url.includes('/media-digests/');
    if (!/^AWS4-HMAC-SHA256 /.test(req.headers.authorization ?? '') || !req.url.includes('versionId=')) {
      res.writeHead(403, { 'content-length': 0 }).end();
      return;
    }
    await jitter(latency.s3);
    const bytes = Buffer.from(page ? fixture.digest_page() : fixture.ciphertext());
    const headers = { 'content-length': bytes.length,
      'x-amz-version-id': page ? 'page+/%?=&' : 'version+/%?=&' };
    if (!page) headers['content-range'] = 'bytes 65600-65616/65617';
    res.writeHead(page ? 200 : 206, headers).end(bytes);
  });
  server.keepAliveTimeout = 60_000;
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const host = `127.0.0.1:${server.address().port}`;

  // workers-rs recognises bindings by constructor name.
  class Fetcher { fetch(req) { return custody(req); } }
  class DurableObjectNamespace {
    idFromName() { return {}; }
    get() { return { fetch: async () => new Response(null, { status: 202 }) }; }
  }
  const custody = async req => {
    const { pathname } = new URL(req.url);
    if (pathname === '/internal/v1/play-windows') return new Response(null, { status: 204 });
    calls.api += 1;
    await req.text();
    await jitter(latency.api);
    return pathname.endsWith('/resolve') ? Response.json(current.snapshot) : new Response(null, { status: 204 });
  };
  const env = {
    API: new Fetcher(),
    NNTP_POOL: new DurableObjectNamespace(),
    PLAY_GRANT_SECRET: grantKey,
    PRIVATE_PLAYBACK_ENABLED: 'true',
    PRIVATE_PLAYBACK_S3_CONFIGURATION: '00000000-0000-4000-8000-000000000005',
    PRIVATE_PLAYBACK_S3_BUCKET: 'fixture-media',
    PRIVATE_PLAYBACK_S3_ENDPOINT: `https://${host}`,
    PRIVATE_PLAYBACK_S3_REGION: 'fixture-1',
    PRIVATE_PLAYBACK_ROOT_VERSION: '00000000-0000-4000-8000-000000000007',
    PRIVATE_PLAYBACK_ROOT_KEY: '07'.repeat(32),
    PRIVATE_PLAYBACK_CUSTODY_SECRET: custodyKey,
    PRIVATE_PLAYBACK_S3_ACCESS_KEY_ID: 'FixtureAccess',
    PRIVATE_PLAYBACK_S3_SECRET_ACCESS_KEY: 'fixture-reader-signing-material',
  };

  // One seek play: request start to the first body byte, then drain and settle.
  async function play(pipelined) {
    const pending = [];
    const before = { ...calls };
    current = grant();
    const req = new Request('https://nntune-stream/play/track', {
      headers: { authorization: `Bearer ${current.bearer}`, range: 'bytes=65536-65536' },
    });
    const start = performance.now();
    const response = await streamFetch(req, pipelined ? { ...env, PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE: 'true' } : env,
      { waitUntil: p => pending.push(p) });
    if (response.status !== 206) throw new Error(`play answered ${response.status}`);
    const reader = response.body.getReader();
    const first = await reader.read();
    const ttfb = performance.now() - start;
    if (first.done || first.value[0] !== 'Z'.charCodeAt(0)) throw new Error('wrong first byte');
    while (!(await reader.read()).done);
    await Promise.all(pending);
    return { ttfb, s3: calls.s3 - before.s3, api: calls.api - before.api };
  }

  const pct = (sorted, p) => sorted[Math.min(sorted.length - 1, Math.ceil(p * sorted.length) - 1)];
  const rows = [];
  for (const [apiMs, s3Ms] of SCENARIOS) {
    Object.assign(latency, { api: apiMs, s3: s3Ms });
    for (let i = 0; i < 3; i += 1) { await play(false); await play(true); }
    const samples = { off: [], on: [] };
    // Interleave the settings so host drift lands on both equally.
    for (let i = 0; i < PLAYS; i += 1) {
      for (const mode of i % 2 ? ['on', 'off'] : ['off', 'on']) samples[mode].push(await play(mode === 'on'));
    }
    // Both settings read the same storage, and plays within one make the same
    // custody calls, or the percentiles compare different work.
    const s3 = new Set([...samples.off, ...samples.on].map(s => s.s3));
    if (s3.size !== 1) throw new Error(`storage reads differ across plays: ${[...s3]}`);
    for (const mode of ['off', 'on']) {
      const api = new Set(samples[mode].map(s => s.api));
      if (api.size !== 1) throw new Error(`custody calls differ across ${mode} plays: ${[...api]}`);
    }
    for (const mode of ['off', 'on']) {
      const ttfb = samples[mode].map(s => s.ttfb).sort((a, b) => a - b);
      rows.push({ api_ms: apiMs, s3_ms: s3Ms, pipelined: mode, plays: ttfb.length,
        p50_ms: +pct(ttfb, 0.5).toFixed(1), p95_ms: +pct(ttfb, 0.95).toFixed(1),
        s3_reads_per_play: samples[mode][0].s3, custody_calls_per_play: samples[mode][0].api });
    }
  }
  server.closeAllConnections();
  server.close();
  fixture.free();
  console.table(rows);
  console.log(JSON.stringify(rows));
}

main().catch(error => { console.error(error); process.exit(1); });
