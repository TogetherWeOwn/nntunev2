'use strict';

const { createCipheriv, createHash, hkdfSync, randomUUID, timingSafeEqual } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');

const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const partBytes = 5_244_160;
const chunkBytes = 65_536;
const KOFRA_BUCKETS = ['nntune-staging', 'nntune-prod'];
const sha = (bytes, encoding) => createHash('sha256').update(bytes).digest(encoding);

function requireThat(valid, step) {
  if (!valid) throw new Error(step);
}

function seal(plaintext, issued) {
  requireThat(/^[0-9a-f]{64}$/.test(issued.file_key ?? '') &&
    /^[0-9a-f]{96}$/.test(issued.media_header ?? ''), 'create key and header');
  const key = Buffer.from(issued.file_key, 'hex');
  delete issued.file_key;
  const header = Buffer.from(issued.media_header, 'hex');
  const salt = header.subarray(0, 16);
  const derive = (label) => Buffer.from(hkdfSync('sha256', key, salt, Buffer.from(label), 32));
  const commitment = derive('velmora.media.v1/commit\x00\x01nntune/media');
  const payload = derive('payload');
  key.fill(0);
  const wire = [header];
  try {
    requireThat(timingSafeEqual(commitment, header.subarray(16)), 'media header commitment');
    for (let start = 0; start < plaintext.length; start += chunkBytes) {
      const end = Math.min(start + chunkBytes, plaintext.length);
      const nonce = Buffer.alloc(12);
      nonce.writeBigUInt64BE(BigInt(start / chunkBytes), 3);
      nonce[11] = Number(end === plaintext.length);
      const cipher = createCipheriv('chacha20-poly1305', payload, nonce, { authTagLength: 16 });
      wire.push(cipher.update(plaintext.subarray(start, end)), cipher.final(), cipher.getAuthTag());
    }
  } finally {
    payload.fill(0);
  }
  const ciphertext = Buffer.concat(wire);
  requireThat(issued.ciphertext_bytes === ciphertext.length &&
    issued.part_count === Math.ceil(ciphertext.length / partBytes), 'ciphertext geometry');
  return ciphertext;
}

function client(send, base, headers = {}) {
  return async (step, method, path, status, body, extra = {}) => {
    const response = await send(new Request(`${base}/v1/ingest/sessions${path}`, {
      method, redirect: 'error', signal: AbortSignal.timeout(60_000),
      headers: { ...headers, ...extra, ...(body === undefined ? {} : { 'content-type': 'application/json' }) },
      body: body === undefined ? undefined : JSON.stringify(body),
    }));
    requireThat(response.status === status, `${step} HTTP ${response.status}, expected ${status}`);
    requireThat(response.headers.get('cache-control') === 'no-store', `${step} no-store`);
    return response.json();
  };
}

function assertStatus(reply, session, state) {
  requireThat(Object.keys(reply).sort().join(',') === 'expires_at,session_id,state' &&
    reply.session_id === session && reply.state === state &&
    Number.isSafeInteger(reply.expires_at), `${state} status shape`);
}

// Kofra buckets append the content-derived media address after the generation.
function partTarget(url, { origin, bucket, session }) {
  const keyPrefix = `/${bucket}/media/${session.replaceAll('-', '')}/`;
  const objectTail = KOFRA_BUCKETS.includes(bucket) ? /^[0-9a-f]{32}\/[0-9a-f]{64}$/ : /^[0-9a-f]{32}$/;
  return url.origin === origin && !url.username && !url.password && !url.hash &&
    url.pathname.startsWith(keyPrefix) && objectTail.test(url.pathname.slice(keyPrefix.length));
}

// Kofra may omit the checksum echo; the Worker then proves the bytes by authenticated readback before
// admission. Any echo must match, and the versioned staging bucket must always echo it.
function partReceipt(response, { bucket, checksum }) {
  const echo = response.headers.get('x-amz-checksum-sha256');
  return response.status === 200 && /^"[\x21\x23-\x7e]{1,126}"$/.test(response.headers.get('etag') ?? '') &&
    (echo === checksum || (echo === null && KOFRA_BUCKETS.includes(bucket)));
}

async function exercise({ sendApi, sendS3, base, origin, bucket, bearer, library, plaintext,
  access = {}, report = () => {}, checkAbort = false }) {
  const anonymous = client(sendApi, base, access);
  requireThat((await anonymous('anonymous create', 'POST', '', 401)).error === 'unauthenticated',
    'anonymous create error');
  const api = client(sendApi, base, { ...access, authorization: `Bearer ${bearer}` });
  const source = { library_id: library, plaintext_bytes: plaintext.length,
    plaintext_sha256: sha(plaintext, 'hex'), title: 'Window 3 synthetic tone', artist: 'NNTune fixture' };
  const idempotency = { 'idempotency-key': randomUUID() };
  const issued = await api('create', 'POST', '', 201, source, idempotency);
  requireThat(uuid.test(issued.session_id) && issued.state === 'active', 'create active session');
  const session = issued.session_id;
  const path = `/${session}`;
  report({ step: 'create', http: 201, state: 'active', session_id: session });
  let completed = false;
  try {
    const ciphertext = seal(plaintext, issued);
    const replay = await api('create replay', 'POST', '', 200, source, idempotency);
    assertStatus(replay, session, 'active');
    requireThat(replay.expires_at === issued.expires_at, 'create replay expiry');
    assertStatus(await api('active status', 'GET', path, 200), session, 'active');
    const parts = [];
    for (let start = 0; start < ciphertext.length; start += partBytes) {
      const bytes = ciphertext.subarray(start, start + partBytes);
      const number = parts.length + 1;
      const checksum = sha(bytes, 'base64');
      const signed = await api('part URL', 'POST', `${path}/parts/${number}`, 200,
        { ciphertext_sha256: checksum });
      const url = new URL(signed.url);
      requireThat(partTarget(url, { origin, bucket, session }), 'presigned URL target');
      requireThat(Object.keys(signed.headers).sort().join(',') === 'content-length,x-amz-checksum-sha256' &&
        signed.headers['content-length'] === String(bytes.length) &&
        signed.headers['x-amz-checksum-sha256'] === checksum &&
        Number.isSafeInteger(signed.expires_at) &&
        signed.expires_at <= Math.floor(Date.now() / 1000) + 300, 'presigned URL headers and expiry');
      const uploaded = await sendS3(new Request(url, {
        method: 'PUT', headers: signed.headers, body: bytes, redirect: 'error',
        signal: AbortSignal.timeout(60_000),
      }));
      requireThat(partReceipt(uploaded, { bucket, checksum }), 'S3 part receipt');
      const etag = uploaded.headers.get('etag');
      parts.push({ part_number: number, etag, ciphertext_sha256: checksum });
    }
    report({ step: 'upload', http: 200, parts: parts.length });
    const body = { source, parts };
    const result = await api('complete', 'POST', `${path}/complete`, 200, body);
    assertStatus(result, session, 'completed');
    completed = true;
    assertStatus(await api('complete replay', 'POST', `${path}/complete`, 200, body), session, 'completed');
    assertStatus(await api('completed status', 'GET', path, 200), session, 'completed');
    report({ step: 'complete, replay and status', http: 200, state: 'completed', session_id: session });
    if (checkAbort) {
      const unused = await api('create abort control', 'POST', '', 201, source,
        { 'idempotency-key': randomUUID() });
      delete unused.file_key;
      requireThat(uuid.test(unused.session_id) && unused.state === 'active', 'abort control session');
      const abortPath = `/${unused.session_id}`;
      report({ step: 'create abort control', http: 201, state: 'active', session_id: unused.session_id });
      for (const [method, suffix] of [['POST', '/abort'], ['POST', '/abort'], ['GET', '']]) {
        assertStatus(await api('abort control', method, abortPath + suffix, 200), unused.session_id, 'aborted');
      }
      report({ step: 'abort, replay and status', http: 200, state: 'aborted', session_id: unused.session_id });
    }
    return result;
  } finally {
    if (!completed) {
      try {
        assertStatus(await api('abort failed exercise', 'POST', `${path}/abort`, 200), session, 'aborted');
        report({ step: 'abort failed exercise', http: 200, state: 'aborted', session_id: session });
      } catch {
        report({ step: 'reconcile session after failed exercise', session_id: session });
      }
    }
  }
}

// Each armed environment has one API origin and its admitted storage buckets.
const TARGETS = {
  staging: { base: 'https://staging.nntune.com', buckets: ['nntunev2-programmatic-ingest-staging', 'nntune-staging'] },
  production: { base: 'https://nntune.com', buckets: ['nntune-prod'] },
};

// Default to staging only when the target is unset; an empty or unknown value never falls back.
function selectTarget(env) {
  const name = env.RANK158_TARGET ?? 'staging';
  requireThat(Object.hasOwn(TARGETS, name), 'known target');
  return TARGETS[name];
}

async function main() {
  const target = selectTarget(process.env);
  const { base } = target;
  const access = {};
  const accessId = process.env.CF_ACCESS_CLIENT_ID;
  const accessSecret = process.env.CF_ACCESS_CLIENT_SECRET;
  requireThat(Boolean(accessId) === Boolean(accessSecret), 'Access credential pair');
  if (accessId) {
    access['cf-access-client-id'] = accessId;
    access['cf-access-client-secret'] = accessSecret;
  }
  const report = (evidence) => process.stdout.write(`${JSON.stringify(evidence)}\n`);
  const build = process.env.RANK158_API_SHA;
  requireThat(/^[0-9a-f]{40}$/.test(build ?? ''), 'expected API build SHA');
  const health = await fetch(new Request(`${base}/healthz`, {
    headers: access, redirect: 'error', signal: AbortSignal.timeout(15_000),
  }));
  requireThat(health.status === 200, 'API health');
  const identity = await health.json();
  requireThat(identity.ok === true && identity.build_sha === build, 'API build identity');
  report({ step: 'health', http: 200, build_sha: build });
  if (process.argv[2] === 'off') {
    const result = await client(fetch, base, access)('dormant create', 'POST', '', 404);
    requireThat(result.error === 'not_found', 'dormant route error');
    report({ step: 'dormant create', http: 404, error: 'not_found' });
    return;
  }
  const { RANK158_BEARER: bearer, RANK158_LIBRARY: library, RANK158_S3_ORIGIN: origin } = process.env;
  // Like the target, an empty bucket override is refused rather than defaulted.
  const bucket = process.env.RANK158_S3_BUCKET ?? target.buckets[0];
  requireThat(target.buckets.includes(bucket), 'admitted bucket');
  requireThat(process.argv[2] === 'verify' && uuid.test(library ?? '') &&
    /^ntk_[A-Za-z0-9_-]{43}$/.test(bearer ?? '') && /^https:\/\/[a-z0-9.-]+$/.test(origin ?? ''),
  'Window 3 inputs');
  const plaintext = readFileSync(join(__dirname, '../fixtures/synthetic-flac/private-staging/tone-b.flac'));
  await exercise({ sendApi: fetch, sendS3: fetch, base, origin, bucket,
    bearer, library, plaintext, access, report, checkAbort: true });
}

module.exports = { exercise, partReceipt, partTarget, selectTarget };
if (require.main === module) {
  main().catch(() => {
    process.stderr.write('Window 3 verification failed. Reconcile the last reported step before retrying.\n');
    process.exitCode = 1;
  });
}
