// Loopback S3-shaped origin for the unmounted Wasm playback transport.
const assert = require('node:assert/strict');
const { createDecipheriv, createHash, createHmac } = require('node:crypto');
const { once } = require('node:events');
const { readFileSync } = require('node:fs');
const { createServer } = require('node:https');
const { test } = require('node:test');
const { setImmediate } = require('node:timers/promises');
const scopedStorageKeys = require('../../../ingest/tests/fixtures/staging_s3_credentials.cjs');
const { make_s3_fixture, fetch: streamFetch, NntpPool } = require('./s3_stream_wasm.cjs');

const path = '/fixture-media/media/00000000000040008000000000000003/00000000000040008000000000000004';
const query = 'versionId=version%2B%2F%25%3F%3D%26';
const span = 'bytes 65600-65616/65617';
const shiftedSpan = 'bytes 65599-65615/65617';
const pagePath = path.replace('/media/', '/media-digests/') + '/00000000000040008000000000000006/00000000';
const pageQuery = 'versionId=page%2B%2F%25%3F%3D%26';
// Settlement uses the verified publication reference, not the URL track id.
const REFERENCE = '00000000-0000-4000-8000-000000000009';
const hash = (value) => createHash('sha256').update(value).digest('hex');
const mac = (key, value) => createHmac('sha256', key).update(value).digest();

function verifyGet(req, host, page = false, range = 'bytes=65600-65616', bucket = 'fixture-media') {
  const objectPath = (page ? pagePath : path).replace('/fixture-media/', `/${bucket}/`);
  const versionQuery = page ? pageQuery : query;
  assert.equal(req.method, 'GET');
  assert.equal(req.url, `${objectPath}?${versionQuery}`);
  assert.equal(req.headers.host, host);
  if (page) assert.equal(req.headers.range, undefined);
  else assert.equal(req.headers.range, range);
  // Undici also appends identity automatically for a ranged request.
  assert.match(req.headers['accept-encoding'], /^identity(?:, identity)?$/);
  assert.equal(req.headers['x-amz-content-sha256'], hash(''));
  // Kofra refuses unsigned object metadata such as cache-control.
  assert.equal(req.headers['cache-control'], undefined);
  assert.equal(req.headers.pragma, undefined);
  const date = req.headers['x-amz-date'];
  assert.match(date, /^\d{8}T\d{6}Z$/);
  const signed = page ? 'host;x-amz-content-sha256;x-amz-date' : 'host;range;x-amz-content-sha256;x-amz-date';
  const headers = signed.split(';').map(key => `${key}:${req.headers[key]}\n`).join('');
  const canonical = ['GET', objectPath, versionQuery, headers, signed, hash('')].join('\n');
  const scope = `${date.slice(0, 8)}/fixture-1/s3/aws4_request`;
  const key = scope.split('/').reduce(mac, Buffer.from('AWS4fixture-reader-signing-material'));
  const signature = mac(key, ['AWS4-HMAC-SHA256', date, scope, hash(canonical)].join('\n'));
  assert.equal(req.headers.authorization,
    `AWS4-HMAC-SHA256 Credential=FixtureAccess/${scope}, SignedHeaders=${signed}, Signature=${signature.toString('hex')}`);
}

test('versioned encrypted playback over a disposable HTTPS origin', { timeout: 20_000 }, async (t) => {
  const fixture = make_s3_fixture();
  const ciphertext = Buffer.from(fixture.ciphertext());
  assert.equal(ciphertext.length, 17);
  let response = {};
  let hits = 0;
  let host;
  const server = createServer({
    key: readFileSync(process.env.S3_FIXTURE_KEY),
    cert: readFileSync(process.env.NODE_EXTRA_CA_CERTS),
  }, (req, res) => {
    hits++;
    verifyGet(req, host);
    if (response.stall) res.once('close', response.closed);
    if (response.stall === 'headers') return;
    const headers = {
      'content-range': span,
      'content-length': ciphertext.length,
      'x-amz-version-id': 'version+/%?=&',
      ...response.headers,
    };
    for (const [name, value] of Object.entries(headers)) {
      if (value !== null) res.setHeader(name, value);
    }
    res.writeHead(response.status ?? 206);
    if (response.stall === 'body') {
      res.write(ciphertext.subarray(0, 8));
      return;
    }
    res.end(response.body ?? ciphertext);
  });
  t.after(() => {
    server.closeAllConnections();
    server.close();
    fixture.free();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  host = `127.0.0.1:${server.address().port}`;
  const endpoint = `https://${host}`;
  const play = (fault = '', timeout = 5000) => fixture.play(endpoint, timeout, fault);
  const refuses = p => assert.rejects(p, error => error === 'storage read refused');

  assert.deepEqual(Buffer.from(await play()), Buffer.from('Z'));
  assert.equal(hits, 1);
  for (const fault of ['provider', 'bucket', 'comma', 'etag', 'stale', 'range']) {
    await refuses(play(fault));
    assert.equal(hits, 1, fault);
  }
  await refuses(fixture.play(`http://${host}`, 5000, ''));
  await refuses(fixture.play(`https://${host}/untrusted-prefix`, 5000, ''));
  assert.equal(hits, 1);

  for (const fault of [
    { status: 302, headers: { location: `${endpoint}/redirected` } },
    { status: 200 },
    { headers: { 'x-amz-version-id': 'wrong-version' } },
    { headers: { 'x-amz-version-id': null } },
    { headers: { 'x-amz-version-id': ['version+/%?=&', 'version+/%?=&'] } },
    { headers: { 'content-range': shiftedSpan } },
    { headers: { 'content-range': 'bytes 65600-65616/65618' } },
    { headers: { 'content-range': [span, span] } },
    { headers: { 'content-length': [17, 17] } },
    { headers: { 'content-length': 16 } },
    { headers: { 'content-length': null, 'transfer-encoding': 'chunked' } },
    { headers: { 'content-encoding': 'identity' } },
    { headers: { 'content-encoding': 'gzip' } },
    { headers: { connection: 'close' }, body: ciphertext.subarray(0, 16) },
    { body: Buffer.from(ciphertext.map(byte => byte ^ 1)) },
  ]) {
    response = fault;
    const before = hits;
    await refuses(play());
    assert.equal(hits, before + 1);
  }

  // The origin sees cancellation while the GET or body read is pending.
  for (const [stall, fault] of [
    ['headers', ''], ['body', ''], ['body', 'drop-body'], ['body', 'drop-read'],
  ]) {
    const before = hits;
    const closed = new Promise(resolve => { response = { stall, closed: resolve }; });
    if (fault) {
      assert.equal((await play(fault)).length, 0);
    } else {
      await refuses(play('', 1000));
    }
    await closed;
    assert.equal(hits, before + 1);
  }
});

const r2Path = '/nntunev2-preview-private/pr7' + path.slice('/fixture-media'.length) + `/${'a'.repeat(64)}`;

function verifyR2Get(req, host) {
  assert.equal(req.method, 'GET');
  assert.equal(req.url, r2Path);
  assert.equal(req.headers.host, host);
  assert.equal(req.headers.range, 'bytes=65600-65616');
  assert.equal(req.headers['if-match'], '"media"');
  assert.equal(req.headers['x-amz-content-sha256'], hash(''));
  const date = req.headers['x-amz-date'];
  const signed = 'host;if-match;range;x-amz-content-sha256;x-amz-date';
  const headers = signed.split(';').map(key => `${key}:${req.headers[key]}\n`).join('');
  const canonical = ['GET', r2Path, '', headers, signed, hash('')].join('\n');
  const scope = `${date.slice(0, 8)}/fixture-1/s3/aws4_request`;
  const key = scope.split('/').reduce(mac, Buffer.from('AWS4fixture-reader-signing-material'));
  const signature = mac(key, ['AWS4-HMAC-SHA256', date, scope, hash(canonical)].join('\n'));
  assert.equal(req.headers.authorization,
    `AWS4-HMAC-SHA256 Credential=FixtureAccess/${scope}, SignedHeaders=${signed}, Signature=${signature.toString('hex')}`);
}

test('R2 preview seeks read only the pinned tag under the preview\'s own prefix', { timeout: 20_000 }, async (t) => {
  const fixture = make_s3_fixture();
  const ciphertext = Buffer.from(fixture.ciphertext());
  // The object R2 currently holds, and whether this origin ignores If-Match.
  let object = {};
  const paths = [];
  let host;
  const server = createServer({
    key: readFileSync(process.env.S3_FIXTURE_KEY),
    cert: readFileSync(process.env.NODE_EXTRA_CA_CERTS),
  }, (req, res) => {
    paths.push(req.url);
    if (!req.url.startsWith('/nntunev2-preview-private/pr7/')) {
      res.writeHead(404);
      res.end();
      return;
    }
    verifyR2Get(req, host);
    const etag = object.etag ?? '"media"';
    if (!object.ignoresIfMatch && req.headers['if-match'] !== etag) {
      res.writeHead(412);
      res.end();
      return;
    }
    const headers = { 'content-range': span, 'content-length': ciphertext.length, etag, ...object.headers };
    for (const [name, value] of Object.entries(headers)) {
      if (value !== null) res.setHeader(name, value);
    }
    res.writeHead(206);
    res.end(object.body ?? ciphertext);
  });
  t.after(() => {
    server.closeAllConnections();
    server.close();
    fixture.free();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  host = `127.0.0.1:${server.address().port}`;
  const play = (fault = 'r2') => fixture.play(`https://${host}`, 5000, fault);
  const refuses = p => assert.rejects(p, error => error === 'storage read refused');

  assert.deepEqual(Buffer.from(await play()), Buffer.from('Z'));
  assert.deepEqual(paths, [r2Path]);
  // A reader without the preview's prefix cannot reach the bucket; another preview's prefix finds nothing.
  await refuses(play('r2-unprefixed'));
  assert.equal(paths.length, 1);
  await refuses(play('r2-other-preview'));
  assert.equal(paths.length, 2);
  assert.ok(paths[1].startsWith('/nntunev2-preview-private/pr8/'));

  for (const fault of [
    { etag: '"overwritten"' },
    { etag: '"overwritten"', ignoresIfMatch: true },
    { ignoresIfMatch: true, headers: { etag: null } },
    { headers: { 'x-amz-version-id': 'fabricated' } },
    { body: Buffer.from(ciphertext.map(byte => byte ^ 1)) },
  ]) {
    object = fault;
    const before = paths.length;
    await refuses(play());
    assert.equal(paths.length, before + 1, JSON.stringify(fault));
  }
  object = {};
  assert.deepEqual(Buffer.from(await play()), Buffer.from('Z'));
});

test('versioned digest pages require exact complete response framing', { timeout: 10_000 }, async (t) => {
  const fixture = make_s3_fixture();
  const page = Buffer.from(fixture.digest_page());
  let host;
  let fault = {};
  const server = createServer({
    key: readFileSync(process.env.S3_FIXTURE_KEY),
    cert: readFileSync(process.env.NODE_EXTRA_CA_CERTS),
  }, (req, res) => {
    verifyGet(req, host, true);
    res.writeHead(fault.status ?? 200, {
      'content-length': page.length,
      'x-amz-version-id': 'page+/%?=&',
      ...fault.headers,
    });
    if (fault.closed) {
      res.once('close', fault.closed);
      res.write(page.subarray(1));
      return;
    }
    res.end(fault.body ?? page);
  });
  t.after(() => {
    server.closeAllConnections();
    server.close();
    fixture.free();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  host = `127.0.0.1:${server.address().port}`;
  const read = () => fixture.read_digest_page(`https://${host}`);
  assert.deepEqual(Buffer.from(await read()), page);
  for (fault of [
    { status: 206 },
    { headers: { 'content-range': 'bytes 0-155/156' } },
    { headers: { 'x-amz-version-id': ['page+/%?=&', 'page+/%?=&'] } },
    { headers: { 'x-amz-version-id': 'wrong-version' } },
    { headers: { 'content-encoding': 'identity' } },
    { headers: { 'content-length': page.length - 1 }, body: page.subarray(1) },
    { headers: { connection: 'close' }, body: page.subarray(1) },
  ]) await assert.rejects(read(), error => error === 'storage read refused');

  const closed = new Promise(resolve => { fault = { closed: resolve }; });
  await assert.rejects(read(), error => error === 'storage read refused');
  await closed;
});

test('Stream fetch serves a pinned encrypted seek and settles only written bytes', { timeout: 20_000 }, async (t) => {
  const fixture = make_s3_fixture();
  const plaintext = Buffer.concat([Buffer.alloc(65_534, 'A'), Buffer.from('XYZ')]);
  const expires = Math.floor(Date.now() / 1000) + 90;
  const grantKey = 'fixture-only-play-grant-key-material';
  const custodyKey = 'fixture-only-transport-authentication-key';
  const play = 'private_1234567890abcdefghijkl';
  function grant(track, playId, epoch, expiry = expires) {
    const payload = Buffer.from(`member|${track}|${playId}|${epoch}|${expiry}|${hash(plaintext)}`).toString('base64url');
    const signed = `v4.${payload}`;
    return `${signed}.${mac(grantKey, signed).toString('base64url')}`;
  }
  const bearer = grant('track', play, 42);
  const original = JSON.parse(fixture.custody(bearer, expires));
  const sealedLength = fixture.full_ciphertext().length;
  let reportedSealedLength = sealedLength;
  let snapshot = original;
  let resolveFault;
  let leaseNo = 0;
  let revokeAt = Infinity;
  let clockHeaders;
  let host;
  let mediaVersionOverride;
  let observedPageVersion = 'page+/%?=&';
  let seekContentRange = span;
  let fullRange = false;
  let fullRangeEnd = 65_616;
  let mediaUnavailableOnce = false;
  let stallTail;
  let truncateTail;
  const fetches = [];
  const reports = [];
  let bucket = 'fixture-media';
  const server = createServer({
    key: readFileSync(process.env.S3_FIXTURE_KEY),
    cert: readFileSync(process.env.NODE_EXTRA_CA_CERTS),
  }, (req, res) => {
    const page = req.url.includes('/media-digests/');
    verifyGet(req, host, page, fullRange ? `bytes=0-${fullRangeEnd}` : undefined, bucket);
    fetches.push(page ? 'page' : 'media');
    if (!page && mediaUnavailableOnce) {
      mediaUnavailableOnce = false;
      res.writeHead(503, { 'content-length': 0 }).end();
      return;
    }
    const bytes = Buffer.from(page ? fixture.digest_page()
      : fullRange ? fixture.full_ciphertext().subarray(0, fullRangeEnd + 1) : fixture.ciphertext());
    const headers = {
      'content-length': bytes.length,
      'x-amz-version-id': page ? observedPageVersion : (mediaVersionOverride ?? 'version+/%?=&'),
    };
    if (!page) headers['content-range'] = fullRange ? `bytes 0-${fullRangeEnd}/${reportedSealedLength}` : seekContentRange;
    if (!page && truncateTail) {
      const truncated = truncateTail;
      truncateTail = undefined;
      res.writeHead(206, { ...headers, connection: 'close' });
      res.write(bytes.subarray(0, -1));
      truncated(() => res.end());
      return;
    }
    res.writeHead(page ? 200 : 206, headers);
    if (!page && stallTail) {
      res.once('close', () => stallTail(res.writableFinished));
      res.write(bytes.subarray(0, -17));
      return;
    }
    res.end(bytes);
  });
  t.after(() => {
    server.closeAllConnections();
    server.close();
    fixture.free();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  host = `127.0.0.1:${server.address().port}`;

  const custody = [];
  class Fetcher {
    constructor(token = bearer, writeBatch) {
      this.token = token;
      this.writeBatch = writeBatch;
    }

    async fetch(req) {
      const { origin, pathname } = new URL(req.url);
      assert.equal(origin, 'https://nntune-api');
      assert.equal(req.method, 'POST');
      if (pathname === '/internal/v1/play-windows' && this.writeBatch) return this.writeBatch(req);
      assert.equal(req.redirect, 'manual');
      assert.equal(await req.text(), this.token);
      assert.equal(req.headers.get('authorization'),
        `PlaybackCustody ${mac(custodyKey, `${pathname}\n${this.token}`).toString('hex')}`);
      custody.push(pathname);
      if (pathname.endsWith('/resolve')) {
        if (resolveFault === 'oversize') {
          return new Response(JSON.stringify(snapshot) + ' '.repeat(2 * 1024 * 1024));
        }
        if (resolveFault === 'stall') {
          return new Promise((_, reject) => {
            req.signal.addEventListener('abort', () => reject(req.signal.reason), { once: true });
          });
        }
        return Response.json(this.token === bearer ? snapshot : JSON.parse(fixture.custody(this.token, expires)),
          { headers: clockHeaders });
      }
      return new Response(null, { status: ++leaseNo >= revokeAt ? 404 : 204 });
    }
  }
  class ServiceStub extends Fetcher {}
  class DurableObjectNamespace {
    constructor(deliver) { this.deliver = deliver; }
    idFromName(user) { assert.equal(user, 'member'); return {}; }
    get() {
      return { fetch: async req => {
        if (this.deliver) return this.deliver(req);
        assert.equal(req.url, 'https://nntp-pool/delivered');
        reports.push(await req.json());
        return new Response(null, { status: 202 });
      } };
    }
  }
  // Preserve backpressure and reject writes that violate the declared length.
  globalThis.FixedLengthStream = class FixedLengthStream extends TransformStream {
    constructor(len) {
      let count = 0;
      super({
        transform(chunk, controller) {
          count += chunk.length;
          assert.ok(count <= len);
          controller.enqueue(chunk);
        },
        flush() { assert.equal(count, len); },
      });
    }
  };
  t.after(() => { delete globalThis.FixedLengthStream; });
  const env = {
    API: new ServiceStub(),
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
  async function open(overrides, suffix, token, headers) {
    const pending = [];
    const req = new Request(`https://nntune-stream${suffix}`, {
      headers: { authorization: `Bearer ${token}`, ...headers },
    });
    const response = await streamFetch(req, { ...env, ...overrides }, { waitUntil: p => pending.push(p) });
    return { req, response, settled: Promise.all(pending) };
  }
  async function request(overrides = {}, suffix = '/play/track', token = bearer, headers = { range: 'bytes=65536-65536' }) {
    const { response, settled } = await open(overrides, suffix, token, headers);
    const bytes = Buffer.from(await response.arrayBuffer());
    await settled;
    return { response, bytes };
  }

  const { response, bytes } = await request();
  assert.equal(response.status, 206);
  assert.equal(response.headers.get('content-range'), 'bytes 65536-65536/65537');
  assert.equal(response.headers.get('cache-control'), 'private, no-store');
  assert.deepEqual(bytes, plaintext.subarray(65_536));
  assert.deepEqual(fetches, ['media', 'page']);
  assert.deepEqual(custody, ['resolve', 'lease', 'lease'].map(x => `/internal/v1/private-playback/${x}`));
  assert.deepEqual(reports, [{ user_id: 'member', play_id: play, track_id: REFERENCE, start: 65_536, end: 65_537, file_bytes: 65_537 }]);

  const status = async (overrides, suffix, token) => (await request(overrides, suffix, token)).response.status;
  const { response: missing, bytes: missingBody } = await request({}, '/health');
  assert.equal(missing.status, 404);
  const reference = missing.headers.get('x-request-id');
  assert.match(reference, /^[a-f0-9]{16}$/);
  assert.match(missingBody.toString(), new RegExp(reference));
  assert.equal(await status({}, '/play/other'), 403);
  assert.equal(await status({}, '/play/track', 'v4.invalid'), 401);
  assert.equal(await status({}, '/play/track', grant('track', play, 42, expires - 120)), 401);
  for (const binding of Object.keys(env).filter(x => x.startsWith('PRIVATE_PLAYBACK_')).concat('API', 'NNTP_POOL')) {
    assert.equal(await status({ [binding]: undefined }), 404, binding);
  }
  assert.equal(await status({ PRIVATE_PLAYBACK_ENABLED: 'false' }), 404);
  assert.equal(custody.length, 3);

  await t.test('custody redirects fail closed before storage reads or settlement', async () => {
    for (const operation of ['resolve', 'lease']) {
      const paths = [];
      const API = new (class ServiceStub extends Fetcher {
        async fetch(req) {
          assert.equal(req.redirect, 'manual');
          const path = new URL(req.url).pathname;
          paths.push(path);
          if (path === `/internal/v1/private-playback/${operation}`) {
            return Response.redirect('https://other.invalid/', 307);
          }
          return super.fetch(req);
        }
      })();
      assert.equal(await status({ API }), 404);
      assert.deepEqual(paths, (operation === 'resolve' ? ['resolve'] : ['resolve', 'lease'])
        .map(path => `/internal/v1/private-playback/${path}`));
    }
    assert.deepEqual(fetches, ['media', 'page']);
    assert.equal(reports.length, 1);
  });

  for (const mismatch of [
    { bearer_sha256: Array(32).fill(0) },
    { catalogue_reference: Array(16).fill(0) },
    { bucket: 'other-media' },
    { media_version: 'version,duplicate' },
    { page_versions: ['null'] },
    { envelope_record: original.envelope_record.map((x, i) => i === 229 ? x ^ 1 : x) },
  ]) {
    snapshot = { ...original, ...mismatch };
    assert.equal(await status(), 404);
  }
  snapshot = original;
  assert.equal(await status({ PRIVATE_PLAYBACK_ROOT_KEY: '08'.repeat(32) }), 404);
  assert.equal(await status({ PRIVATE_PLAYBACK_ROOT_VERSION: '00000000-0000-4000-8000-000000000008' }), 404);
  assert.equal(await status({ PRIVATE_PLAYBACK_S3_CONFIGURATION: '00000000-0000-4000-8000-000000000008' }), 404);
  for (resolveFault of ['oversize', 'stall']) assert.equal(await status(), 404, resolveFault);
  resolveFault = undefined;
  revokeAt = leaseNo + 1;
  assert.equal(await status(), 404);
  assert.equal(fetches.length, 2);
  revokeAt = leaseNo + 2;
  assert.equal(await status(), 404);
  assert.equal(fetches.length, 4);
  revokeAt = Infinity;

  await t.test('closed or partial encryption metadata never falls back to AUDIO_CACHE and reopens cleanly', { timeout: 5_000 }, async (t) => {
    const firstFetch = fetches.length, firstReport = reports.length;
    const cacheReads = [];
    const AUDIO_CACHE = new class R2Bucket {
      async get(key) { cacheReads.push(key); return null; }
      async head(key) { cacheReads.push(key); return null; }
    }();
    const legacyPayload = Buffer.from(`member|track|legacy-play|42|${expires}`).toString('base64url');
    const legacy = `v2.${legacyPayload}.${mac(grantKey, legacyPayload).toString('base64url')}`;
    assert.equal(await status({ AUDIO_CACHE }, '/play/track', legacy), 404);
    assert.equal(cacheReads[0], 'track/track');
    cacheReads.length = 0;

    const closedPaths = [];
    const closedApi = new class Fetcher {
      async fetch(req) {
        closedPaths.push(new URL(req.url).pathname);
        return new Response(null, { status: 404 });
      }
    }();
    t.after(() => { snapshot = original; });

    assert.equal(await status({ PRIVATE_PLAYBACK_ENABLED: 'false', AUDIO_CACHE }), 404);
    assert.equal(await status({ API: closedApi, AUDIO_CACHE }), 404);
    assert.deepEqual(closedPaths, ['/internal/v1/private-playback/resolve']);
    for (const partial of [
      { header: [] }, { header: original.header.map((x, i) => i === 0 ? x ^ 1 : x) },
      { envelope_record: [] }, { envelope_record: original.envelope_record.slice(0, 229) },
      { page_hashes: [] },
      { media_version: '' }, { media_version: 'null' },
      { key: '' }, { plaintext_len: 0 },
    ]) {
      snapshot = { ...original, ...partial };
      assert.equal(await status({ AUDIO_CACHE }), 404, JSON.stringify(Object.keys(partial)));
    }
    assert.deepEqual(cacheReads, []);
    assert.deepEqual(fetches.slice(firstFetch), []);
    assert.deepEqual(reports.slice(firstReport), []);

    snapshot = { ...original, page_hashes: [original.page_hashes[0].map((x, i) => i === 0 ? x ^ 1 : x)] };
    const refused = await request({ AUDIO_CACHE });
    assert.equal(refused.response.status, 502);
    assert.equal(refused.response.headers.get('content-range'), null);
    assert.equal(JSON.parse(refused.bytes).code, 'upstream_unavailable');
    assert.deepEqual(fetches.slice(firstFetch), ['media', 'page']);
    assert.deepEqual(reports.slice(firstReport), []);

    snapshot = original;
    const reopened = await request({ AUDIO_CACHE });
    assert.equal(reopened.response.status, 206);
    assert.equal(reopened.response.headers.get('content-range'), 'bytes 65536-65536/65537');
    assert.deepEqual(reopened.bytes, plaintext.subarray(65_536));
    assert.deepEqual(cacheReads, []);
    assert.deepEqual(fetches.slice(firstFetch), ['media', 'page', 'media', 'page']);
    assert.deepEqual(reports.slice(firstReport), [{
      user_id: 'member', play_id: play, track_id: REFERENCE, start: 65_536, end: 65_537, file_bytes: 65_537,
    }]);
  });

  await t.test('a mismatched media version delivers and counts no media', async (t) => {
    const fetchStart = fetches.length;
    const reportStart = reports.length;
    // Use the same status, range, length and ciphertext as the successful seek.
    mediaVersionOverride = 'wrong-version';
    t.after(() => { mediaVersionOverride = undefined; });
    const refused = await request();
    assert.equal(refused.response.status, 502);
    assert.equal(refused.response.headers.get('content-range'), null);
    assert.equal(JSON.parse(refused.bytes).code, 'upstream_unavailable');
    assert.deepEqual(fetches.slice(fetchStart), ['media']);
    assert.equal(reports.length, reportStart);
  });

  await t.test('a surplus byte in a pinned media body delivers and counts no media', async (t) => {
    const fetchStart = fetches.length;
    const reportStart = reports.length;
    const fetch = globalThis.fetch;
    let appendSurplus = true;
    t.mock.method(globalThis, 'fetch', async (req) => {
      const response = await fetch(req);
      if (!appendSurplus || req.url !== `https://${host}${path}?${query}`) return response;
      appendSurplus = false;
      assert.equal(response.status, 206);
      assert.equal(response.headers.get('content-range'), span);
      assert.equal(response.headers.get('x-amz-version-id'), 'version+/%?=&');
      assert.equal(response.headers.get('content-length'), '17');
      // Model the surplus at the Fetch boundary after HTTPS has framed the body.
      const body = response.body.pipeThrough(new TransformStream({
        flush(controller) { controller.enqueue(Uint8Array.of(0)); },
      }));
      return new Response(body, { status: response.status, headers: response.headers });
    });

    const refused = await request();
    assert.equal(refused.response.status, 502);
    assert.equal(refused.response.headers.get('content-range'), null);
    const error = JSON.parse(refused.bytes);
    assert.equal(error.code, 'upstream_unavailable');
    assert.equal(error.retryable, true);
    assert.deepEqual(fetches.slice(fetchStart), ['media', 'page']);
    assert.deepEqual(reports.slice(reportStart), []);

    const control = await request();
    assert.equal(control.response.status, 206);
    assert.equal(control.response.headers.get('content-range'), 'bytes 65536-65536/65537');
    assert.deepEqual(control.bytes, plaintext.subarray(65_536));
    assert.deepEqual(fetches.slice(fetchStart), ['media', 'page', 'media', 'page']);
    assert.deepEqual(reports.slice(reportStart), [{
      user_id: 'member', play_id: play, track_id: REFERENCE, start: 65_536, end: 65_537, file_bytes: 65_537,
    }]);
  });

  const pageFaultStart = fetches.length;
  const pageReportStart = reports.length;
  observedPageVersion = 'wrong-version';
  assert.equal(await status(), 502);
  assert.deepEqual(fetches.slice(pageFaultStart), ['media', 'page']);
  assert.equal(reports.length, pageReportStart);
  observedPageVersion = 'page+/%?=&';

  await t.test('a shifted Content-Range is refused and the same request can be retried', async (t) => {
    const fetchStart = fetches.length;
    const reportStart = reports.length;
    // Keep the status, version, length and authentic ciphertext from the successful seek.
    seekContentRange = shiftedSpan;
    t.after(() => { seekContentRange = span; });
    const refused = await request();
    assert.equal(refused.response.status, 502);
    assert.equal(refused.response.headers.get('content-range'), null);
    const error = JSON.parse(refused.bytes);
    assert.equal(error.code, 'upstream_unavailable');
    assert.equal(error.retryable, true);
    assert.deepEqual(fetches.slice(fetchStart), ['media']);
    assert.equal(reports.length, reportStart);

    seekContentRange = span;
    const retry = await request();
    assert.equal(retry.response.status, 206);
    assert.equal(retry.response.headers.get('content-range'), 'bytes 65536-65536/65537');
    assert.deepEqual(retry.bytes, plaintext.subarray(65_536));
    assert.deepEqual(fetches.slice(fetchStart), ['media', 'media', 'page']);
    assert.deepEqual(reports.slice(reportStart), [{
      user_id: 'member', play_id: play, track_id: REFERENCE, start: 65_536, end: 65_537, file_bytes: 65_537,
    }]);
  });

  fullRange = true;
  const boundedSeek = { range: 'bytes=65534-65540' };
  await t.test('a bounded range crossing the short final chunk ends at media EOF', { timeout: 5_000 }, async () => {
    const firstFetch = fetches.length;
    const firstReport = reports.length;
    // request() drains the body to EOF before returning.
    const { response, bytes } = await request({}, '/play/track', bearer, boundedSeek);
    assert.equal(response.status, 206);
    assert.equal(response.headers.get('content-range'), 'bytes 65534-65536/65537');
    assert.deepEqual(bytes, Buffer.from('XYZ'));
    assert.deepEqual(fetches.slice(firstFetch), ['media', 'page']);
    assert.deepEqual(reports.slice(firstReport), [{
      user_id: 'member', play_id: play, track_id: REFERENCE, start: 65_534, end: 65_537, file_bytes: 65_537,
    }]);
  });

  await t.test('a sealed piece is the range route bytes under the key its pool object released', { timeout: 5_000 }, async (t) => {
    const salt = Buffer.alloc(16, 9), key = Buffer.alloc(32, 5);
    const asks = [];
    const release = () => Response.json({ salt: salt.toString('hex'), piece_key: key.toString('hex') });
    let answer = release;
    const logs = t.mock.method(console, 'log', () => {});
    const errorClass = () => logs.mock.calls.map(({ arguments: [record] }) => record)
      .findLast(record => record.event === 'stream.request.served').fields.error_class;
    const NNTP_POOL = new DurableObjectNamespace(async req => {
      assert.equal(req.url, 'https://nntp-pool/piece');
      asks.push(await req.json());
      return answer();
    });
    clockHeaders = { 'x-nntune-lease-slot': '2', 'x-nntune-track-duration-ms': '10000' };
    t.after(() => { clockHeaders = undefined; });
    const reportStart = reports.length;
    const custodyStart = custody.length;
    const piece = (n = 0) => request({ NNTP_POOL }, `/piece/track/${n}`, bearer, {});
    const { response, bytes } = await piece();
    assert.equal(response.status, 200);
    const checks = ['resolve', 'lease'].map(x => `/internal/v1/private-playback/${x}`);
    assert.deepEqual(custody.slice(custodyStart), checks);
    assert.equal(response.headers.get('content-type'), 'application/octet-stream');
    assert.equal(response.headers.get('cache-control'), 'private, no-store');
    assert.deepEqual(asks, [{
      slot: 2, play_id: play, epoch: 42, n: 0, cost_ms: 10_000,
      delivered: { user_id: 'member', play_id: play, track_id: REFERENCE, start: 0, end: 65_537, file_bytes: 65_537 },
    }]);
    // version | id length | play id | epoch | piece | salt | expires_at, then 16 KiB sub-chunks.
    const id = play.length, head = bytes.subarray(0, 39 + id);
    assert.equal(head[0], 2);
    assert.equal(head.subarray(3, 3 + id).toString(), play);
    assert.equal(head.readBigUInt64BE(3 + id), 42n);
    assert.equal(head.readUInt32BE(11 + id), 0);
    assert.deepEqual(head.subarray(15 + id, 31 + id), salt);
    assert.ok(Math.abs(Number(head.readBigUInt64BE(31 + id)) - Date.now() / 1000 - 30) < 5);
    const body = bytes.subarray(head.length), opened = [];
    for (let i = 0; i * 16_400 < body.length; i++) {
      const chunk = body.subarray(i * 16_400, (i + 1) * 16_400);
      const iv = Buffer.alloc(12);
      iv.writeUInt32BE(i, 8);
      const last = (i + 1) * 16_400 >= body.length;
      const aad = Buffer.concat([head, Buffer.from([0, 0, 0, i, last ? 1 : 0])]);
      const decipher = createDecipheriv('aes-256-gcm', key, iv).setAAD(aad).setAuthTag(chunk.subarray(-16));
      opened.push(decipher.update(chunk.subarray(0, -16)), decipher.final());
    }
    assert.deepEqual(Buffer.concat(opened), plaintext);
    assert.equal(reports.length, reportStart, 'a piece is metered by its pool call, not /delivered');

    answer = () => Response.json({ error: 'piece_budget_exhausted' }, { status: 429, headers: { 'retry-after': '7' } });
    const exhausted = await piece();
    assert.equal(exhausted.response.status, 429);
    assert.equal(exhausted.response.headers.get('retry-after'), '7');
    assert.equal(JSON.parse(exhausted.bytes).code, 'piece_budget_exhausted');
    assert.equal(errorClass(), 'piece_budget_exhausted', 'a paced player is not logged as a client error');
    answer = () => new Response(null, { status: 404 });
    assert.equal((await piece()).response.status, 404);
    assert.equal(errorClass(), 'client_error');
    const asked = asks.length;
    assert.equal((await piece(1)).response.status, 404, 'there is no second piece');
    assert.equal(asks.length, asked);
    answer = release;
    assert.equal((await piece()).response.status, 200);
    assert.deepEqual(custody.slice(custodyStart), checks, 'later pieces ride the first one\'s checks');

    // A new grant holds no pass, so its first piece reads the clock headers again.
    const fresh = async (epoch) => {
      const token = grant('track', play, epoch);
      return (await request({ NNTP_POOL, API: new ServiceStub(token) }, '/piece/track/0', token, {})).response.status;
    };
    assert.equal(await fresh(43), 200);
    clockHeaders = undefined;
    assert.equal(await fresh(44), 404, 'no clock headers, no piece');
  });

  await t.test('a sealed piece is sent while storage is still being read, and breaks off when storage does', { timeout: 5_000 }, async (t) => {
    const NNTP_POOL = new DurableObjectNamespace(async () => Response.json({ salt: '09'.repeat(16), piece_key: '05'.repeat(32) }));
    clockHeaders = { 'x-nntune-lease-slot': '2', 'x-nntune-track-duration-ms': '10000' };
    t.after(() => { clockHeaders = undefined; });
    const firstFetch = fetches.length;
    const storageWaits = new Promise(resolve => { truncateTail = resolve; });
    const { response, settled } = await open({ NNTP_POOL }, '/piece/track/0', bearer, {});
    const breakOff = await storageWaits;
    assert.equal(response.status, 200);
    const sealedLen = 39 + play.length + plaintext.length + 5 * 16;
    assert.equal(response.headers.get('x-nntune-relay-length'), String(sealedLen));
    const reader = response.body.getReader();
    let read = 0;
    while (read < 39 + play.length + 4 * 16_400) read += (await reader.read()).value.length;
    breakOff();
    await assert.rejects(reader.read());
    await settled;

    const retry = await request({ NNTP_POOL }, '/piece/track/0', bearer, {});
    assert.equal(retry.bytes.length, sealedLen);
    assert.equal(fetches.slice(firstFetch).filter(what => what === 'media').length, 2);
  });

  await t.test('a transient usage write retries the batch after valid range reads', { timeout: 5_000 }, async (t) => {
    const meterKey = 'fixture-only-meter-sink-key-material';
    // Deliver this track first and use the lower play id for timestamp ties
    // so its write lands before the one that fails.
    const otherPlay = 'private_0000000000abcdefghijkl';
    const otherBearer = grant('other-track', otherPlay, 41);
    const ledger = new Map();
    const writes = [];
    const batches = [];
    const deliveryStatuses = [];
    let failWrite = true;
    async function writeBatch(req) {
      assert.equal(req.method, 'POST');
      assert.equal(req.url, 'https://nntune-api/internal/v1/play-windows');
      const body = await req.text();
      const authorization = req.headers.get('authorization');
      const match = /^MeterSink (\d+)\./.exec(authorization);
      assert.ok(match, 'usage batch must be signed');
      const [, timestamp] = match;
      assert.equal(authorization,
        `MeterSink ${timestamp}.${mac(meterKey, `${timestamp}.${body}`).toString('hex')}`);
      const { windows } = JSON.parse(body);
      batches.push(windows);
      for (const window of windows) {
        if (window.play_id === play && failWrite) {
          failWrite = false;
          return new Response(null, { status: 500 });
        }
        const key = `${window.user_id}/${window.track_id}/${window.play_id}`;
        if (window.union_bytes > (ledger.get(key) ?? 0)) {
          ledger.set(key, window.union_bytes);
          writes.push(key);
        }
      }
      return Response.json({ accepted: windows.map(window => window.play_id), fenced: [], rejected: [] });
    }

    const stored = new Map();
    let alarm = null;
    // Run the real pool's /delivered and alarm handlers with in-memory DO
    // storage. The synthetic API binding supplies only the ledger boundary.
    const storage = {
      async get(key) { return structuredClone(stored.get(key)); },
      async put(key, value) { stored.set(key, structuredClone(value)); },
      async getAlarm() { return alarm; },
      async setAlarm(date) { alarm = +date; },
    };
    const pool = new NntpPool({ id: { name: 'member' }, storage }, {
      API: new ServiceStub(bearer, writeBatch), METER_SINK_SECRET: meterKey,
    });
    t.after(() => pool.free());
    const NNTP_POOL = new DurableObjectNamespace(async req => {
      const reply = await pool.fetch(req);
      deliveryStatuses.push(reply.status);
      return reply;
    });
    for (const [track, token, range, contentRange, expected] of [
      ['other-track', otherBearer, 'bytes=65535-65536', 'bytes 65535-65536/65537', 'YZ'],
      ['track', bearer, boundedSeek.range, 'bytes 65534-65536/65537', 'XYZ'],
    ]) {
      const { response, bytes } = await request({ API: new Fetcher(token), NNTP_POOL },
        `/play/${track}`, token, { range });
      assert.equal(response.status, 206);
      assert.equal(response.headers.get('content-range'), contentRange);
      assert.deepEqual(bytes, Buffer.from(expected));
    }
    assert.deepEqual(deliveryStatuses, [202, 202]);
    assert.ok(alarm > Date.now(), 'delivery armed the flush');

    // Model the platform consuming an alarm before invoking its handler.
    const runAlarm = async () => {
      assert.notEqual(alarm, null);
      alarm = null;
      assert.equal((await pool.alarm()).status, 200);
    };
    const otherKey = `member/${REFERENCE}/${otherPlay}`;
    const playKey = `member/${REFERENCE}/${play}`;
    await runAlarm();
    assert.equal(batches.length, 1);
    assert.deepEqual(batches[0].map(({ started_at, ...window }) => window), [
      { user_id: 'member', track_id: REFERENCE, play_id: otherPlay, union_bytes: 2, file_bytes: 65_537 },
      { user_id: 'member', track_id: REFERENCE, play_id: play, union_bytes: 3, file_bytes: 65_537 },
    ]);
    assert.deepEqual([...ledger], [[otherKey, 2]]);
    assert.ok(alarm > Date.now(), 'the write error rearmed the flush');

    await runAlarm();
    assert.deepEqual(batches, [batches[0], batches[0]], 'retry sends the same cumulative windows');
    assert.deepEqual([...ledger], [[otherKey, 2], [playKey, 3]]);
    assert.deepEqual(writes, [otherKey, playKey]);
    const flushed = stored.get('meter_book_v1').plays;
    assert.equal(flushed.get(otherPlay).flushed_bytes, 2);
    assert.equal(flushed.get(play).flushed_bytes, 3);
    assert.equal(alarm, null, 'the accepted batch needs no further retry');
  });

  await t.test('a temporarily unavailable range delivers and counts bytes only on retry', async (t) => {
    const firstFetch = fetches.length;
    const firstReport = reports.length;
    const headers = { range: 'bytes=65535-65536' };
    mediaUnavailableOnce = true;
    t.after(() => { mediaUnavailableOnce = false; });

    const refused = await request({}, '/play/track', bearer, headers);
    assert.equal(refused.response.status, 502);
    assert.equal(refused.response.headers.get('content-range'), null);
    const error = JSON.parse(refused.bytes);
    assert.equal(error.code, 'upstream_unavailable');
    assert.equal(error.retryable, true);
    assert.deepEqual(fetches.slice(firstFetch), ['media']);
    assert.deepEqual(reports.slice(firstReport), []);

    // verifyGet checks the same signed version and ciphertext range on both GETs.
    const retry = await request({}, '/play/track', bearer, headers);
    assert.equal(retry.response.status, 206);
    assert.equal(retry.response.headers.get('content-range'), 'bytes 65535-65536/65537');
    assert.deepEqual(retry.bytes, Buffer.from('YZ'));
    assert.deepEqual(fetches.slice(firstFetch), ['media', 'media', 'page']);
    assert.deepEqual(reports.slice(firstReport), [{
      user_id: 'member', play_id: play, track_id: REFERENCE, start: 65_535, end: 65_537, file_bytes: 65_537,
    }]);
  });

  await t.test('a pipelined first-read failure answers 404 only on an authoritative lease denial', async (t) => {
    const firstReport = reports.length;
    const headers = { range: 'bytes=65535-65536' };
    t.after(() => { mediaUnavailableOnce = false; });
    for (const [recheck, expected] of [[503, 502], [404, 404], [204, 502]]) {
      const leases = [];
      const API = new (class ServiceStub extends Fetcher {
        async fetch(req) {
          if (new URL(req.url).pathname.endsWith('/lease')) {
            // The check beside the reads passes; the post-failure recheck answers `recheck`.
            leases.push(recheck);
            return new Response(null, { status: leases.length === 1 ? 204 : recheck });
          }
          return super.fetch(req);
        }
      })();
      mediaUnavailableOnce = true;
      const failed = await request({ API, PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE: 'true' }, '/play/track', bearer, headers);
      assert.equal(failed.response.status, expected, `recheck ${recheck}`);
      assert.equal(failed.response.headers.get('content-range'), null);
      assert.equal(leases.length, 2, `recheck ${recheck}`);
    }
    assert.deepEqual(reports.slice(firstReport), []);
  });

  await t.test('a wrong encrypted object length delivers and counts no media', { timeout: 5_000 }, async (t) => {
    const firstFetch = fetches.length;
    const firstReport = reports.length;
    reportedSealedLength = sealedLength + 1;
    t.after(() => { reportedSealedLength = sealedLength; });

    const { response, bytes } = await request({}, '/play/track', bearer, boundedSeek);
    assert.equal(response.status, 502);
    assert.equal(response.headers.get('content-range'), null);
    assert.equal(JSON.parse(bytes).code, 'upstream_unavailable');
    assert.deepEqual(fetches.slice(firstFetch), ['media']);
    assert.equal(reports.length, firstReport);
  });

  for (const [name, short] of [
    ['an empty media chunk after delivery preserves the tail and receipt', false],
    ['true EOF after the prefix aborts and reports only the prefix', true],
  ]) {
    await t.test(name, { timeout: 5_000 }, async (t) => {
      const firstFetch = fetches.length;
      const firstReport = reports.length;
      const prefixRead = Promise.withResolvers();
      const fetch = globalThis.fetch;
      t.mock.method(globalThis, 'fetch', async (req) => {
        const response = await fetch(req);
        if (req.url !== `https://${host}${path}?${query}`) return response;
        const bytes = new Uint8Array(await response.arrayBuffer());
        // The last frame is one plaintext byte plus its 16-byte tag.
        const body = new ReadableStream({
          start(controller) { controller.enqueue(bytes.subarray(0, -17)); },
          async pull(controller) {
            // Expose the next read result only after the client receives the prefix.
            await prefixRead.promise;
            if (!short) {
              controller.enqueue(new Uint8Array(0));
              controller.enqueue(bytes.subarray(-17));
            }
            controller.close();
          },
        });
        return new Response(body, { status: response.status, headers: response.headers });
      });

      const { response, settled } = await open({}, '/play/track', bearer, { range: 'bytes=65534-65536' });
      assert.equal(response.status, 206);
      assert.equal(response.headers.get('content-range'), 'bytes 65534-65536/65537');
      const client = response.body.getReader();
      const first = await client.read();
      prefixRead.resolve();
      assert.equal(first.done, false);
      assert.deepEqual(Buffer.from(first.value), Buffer.from('XY'));
      if (short) {
        await assert.rejects(client.read());
      } else {
        const tail = await client.read();
        assert.equal(tail.done, false);
        assert.deepEqual(Buffer.from(tail.value), Buffer.from('Z'));
        assert.equal((await client.read()).done, true);
      }
      await settled;
      assert.deepEqual(fetches.slice(firstFetch), ['media', 'page']);
      assert.deepEqual(reports.slice(firstReport), [{
        user_id: 'member', play_id: play, track_id: REFERENCE,
        start: 65_534, end: short ? 65_536 : 65_537, file_bytes: 65_537,
      }]);
    });
  }

  await t.test('re-reading an earlier pinned range delivers bytes without new credit', { timeout: 5_000 }, async (t) => {
    const { NntpPool } = require('./s3_stream_wasm.cjs');
    const stored = new Map();
    let alarm = null;
    const storage = {
      async get(key) { return structuredClone(stored.get(key)); },
      async put(key, value) { stored.set(key, structuredClone(value)); },
      async getAlarm() { return alarm; },
      async setAlarm(date) { alarm = +date; },
    };
    const windows = [];
    const sink = new class Fetcher {
      async fetch(req) {
        assert.equal(req.url, 'https://nntune-api/internal/v1/play-windows');
        const batch = (await req.json()).windows;
        windows.push(...batch);
        return Response.json({ accepted: batch.map(window => window.play_id) });
      }
    }();
    const pool = new NntpPool({ id: { name: 'member' }, storage }, {
      API: sink, METER_SINK_SECRET: 'fixture-only-meter-sink-key-material',
    });
    t.after(() => {
      pool.free();
      fullRange = true;
      fullRangeEnd = 65_616;
    });
    // Give this sequence a fresh meter while retaining the original signed grant and pins.
    const NNTP_POOL = new DurableObjectNamespace();
    NNTP_POOL.get = () => ({ fetch: async req => {
      reports.push(await req.clone().json());
      const reply = await pool.fetch(req);
      assert.equal(reply.status, 202);
      return reply;
    } });
    for (const [start, end, expected, credited] of [
      [65_533, 65_535, 'AX', [2]],
      [65_536, 65_537, 'Z', [2, 3]],
      [65_533, 65_535, 'AX', [2, 3]],
    ]) {
      // Leave byte 65535 unread so a seek position cannot stand in for the union.
      fullRange = end < plaintext.length;
      fullRangeEnd = 65_599;
      const firstFetch = fetches.length;
      const firstReport = reports.length;
      const { response, bytes } = await request({ NNTP_POOL }, '/play/track', bearer,
        { range: `bytes=${start}-${end - 1}` });
      assert.equal(response.status, 206);
      assert.equal(response.headers.get('content-range'), `bytes ${start}-${end - 1}/${plaintext.length}`);
      assert.deepEqual(bytes, Buffer.from(expected));
      assert.deepEqual(fetches.slice(firstFetch), ['media', 'page']);
      assert.deepEqual(reports.slice(firstReport), [{
        user_id: 'member', play_id: play, track_id: REFERENCE, start, end, file_bytes: plaintext.length,
      }]);

      assert.notEqual(alarm, null);
      alarm = null; // The platform consumes the alarm before invoking its handler.
      assert.equal((await pool.alarm()).status, 200);
      assert.deepEqual(windows.map(window => window.union_bytes), credited);
      assert.equal(stored.get('meter_book_v1').plays.get(play).flushed_bytes, credited.at(-1));
      assert.equal(alarm, null);
    }
  });

  await t.test('canceling a v4 response stops a pending read at the HTTPS origin', { timeout: 5_000 }, async (t) => {
    const logs = t.mock.method(console, 'log', () => {});
    const trace = '0123456789abcdef0123456789abcdef';
    const observationId = 'fedcba9876543210fedcba9876543210';
    const setting = `${observationId}:${hash('track')}`;
    const stage = { ENVIRONMENT: 'staging', PRIVATE_PLAYBACK_READ_OBSERVATION: setting };
    const headers = { range: 'bytes=0-65536', 'x-trace-id': trace };
    for (const [overrides, inbound] of [
      [{ ENVIRONMENT: 'staging' }, headers],
      [{ ...stage, ENVIRONMENT: 'production' }, headers],
      [{ ...stage, PRIVATE_PLAYBACK_READ_OBSERVATION: `${observationId}:${hash('other-track')}` }, headers],
      [stage, { range: headers.range }],
    ]) assert.deepEqual((await request(overrides, '/play/track', bearer, inbound)).bytes, plaintext);
    const records = () => logs.mock.calls.map(({ arguments: args }) =>
      typeof args[0] === 'string' ? JSON.parse(args[0]) : args[0]
    ).filter(record => record.event !== 'stream.request.served');
    assert.equal(records().length, 0);

    const events = () => records().map(({ ts, event, ...fields }) => {
      assert.ok(Number.isFinite(Date.parse(ts)));
      assert.deepEqual(fields, {
        worker: 'stream', level: 'info', trace_id: trace, fields: { observation_id: observationId },
      });
      return event;
    });
    const started = 'private_storage_read_started';
    const completed = 'private_storage_read_completed';
    const aborted = 'private_storage_read_aborted';
    assert.deepEqual((await request(stage, '/play/track', bearer, headers)).bytes, plaintext);
    assert.deepEqual(events(), [started, completed]);

    // Workerd copies the pending Fetch read's error across the body adapter.
    const fetch = globalThis.fetch;
    let copiedRejection = false;
    t.mock.method(globalThis, 'fetch', async req => {
      const reply = await fetch(req);
      if (req.url !== `https://${host}${path}?${query}`) return reply;
      const source = reply.body.getReader();
      const body = new ReadableStream({
        async pull(controller) {
          try {
            const part = await source.read();
            if (part.done) controller.close();
            else controller.enqueue(part.value);
          } catch (error) {
            const copy = structuredClone(error);
            assert.notEqual(copy, error);
            copiedRejection = true;
            controller.error(copy);
          }
        },
      });
      return new Response(body, { status: reply.status, headers: reply.headers });
    });
    const closed = new Promise(resolve => { stallTail = resolve; });
    const { req, response, settled } = await open(stage, '/play/track', bearer, headers);
    assert.equal(response.status, 206);
    const client = response.body.getReader();
    const first = await client.read();
    assert.equal(first.done, false);
    assert.deepEqual(Buffer.from(first.value), plaintext.subarray(0, 65_536));
    await setImmediate();
    assert.deepEqual(events(), [started, completed, started]);
    await client.cancel();
    // Reader cancellation leaves the inbound Request signal untouched. The
    // origin must close before sending the final frame and before expiry.
    assert.equal(req.signal.aborted, false);
    assert.equal(await closed, false);
    stallTail = undefined;
    await settled;
    assert.equal(copiedRejection, true);
    assert.deepEqual(events(), [started, completed, started, aborted]);
    assert.deepEqual(reports.at(-1), {
      user_id: 'member', play_id: play, track_id: REFERENCE, start: 0, end: 65_536, file_bytes: 65_537,
    });
  });

  await t.test('a short pinned range aborts and a retry delivers only the missing bytes', { timeout: 5_000 }, async () => {
    const firstFetch = fetches.length;
    const firstReport = reports.length;
    const identity = { user_id: 'member', play_id: play, track_id: REFERENCE, file_bytes: plaintext.length };
    const prefix = { ...identity, start: 65_534, end: 65_536 };
    const tail = { ...identity, start: 65_536, end: 65_537 };
    const providerClose = new Promise(resolve => { truncateTail = resolve; });
    const { req, response, settled } = await open({}, '/play/track', bearer, { range: 'bytes=65534-65536' });
    assert.equal(response.status, 206);
    assert.equal(response.headers.get('content-range'), 'bytes 65534-65536/65537');
    const reader = response.body.getReader();
    const first = await reader.read();
    assert.equal(first.done, false);
    assert.deepEqual(Buffer.from(first.value), Buffer.from('XY'));
    // Close the provider connection after playback has consumed the verified prefix.
    const closeProvider = await providerClose;
    closeProvider();
    // Worker aborts the writer without a reason. A close would hit the fixture's length assertion.
    await assert.rejects(reader.read(), reason => reason === undefined, 'the Worker must abort the response');
    assert.equal(req.signal.aborted, false);
    await settled;
    assert.deepEqual(fetches.slice(firstFetch), ['media', 'page']);
    assert.deepEqual(reports.slice(firstReport), [prefix]);

    fullRange = false;
    const retry = await request();
    assert.equal(retry.response.status, 206);
    assert.equal(retry.response.headers.get('content-range'), 'bytes 65536-65536/65537');
    assert.deepEqual(Buffer.concat([Buffer.from(first.value), retry.bytes]), Buffer.from('XYZ'));
    assert.deepEqual(fetches.slice(firstFetch), ['media', 'page', 'media', 'page']);
    assert.deepEqual(reports.slice(firstReport), [prefix, tail]);
  });

  await t.test('armed Kofra playback requires its scoped reader bindings', async (t) => {
    bucket = 'nntune-staging';
    snapshot = { ...original, bucket };
    const firstFetch = fetches.length;
    const scoped = {
      PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS: 'true',
      PRIVATE_PLAYBACK_S3_BUCKET: bucket,
    };
    assert.equal(await status(scoped), 404);
    assert.equal(fetches.length, firstFetch);
    const played = await request({
      ...scoped,
      PRIVATE_PLAYBACK_S3_ACCESS_KEY_ID: undefined,
      PRIVATE_PLAYBACK_S3_SECRET_ACCESS_KEY: undefined,
      ...scopedStorageKeys(t, 'stream', 'FixtureAccess', 'fixture-reader-signing-material'),
    });
    assert.equal(played.response.status, 206);
    assert.deepEqual(played.bytes, Buffer.from('Z'));
    assert.deepEqual(fetches.slice(firstFetch), ['media', 'page']);
  });
});
