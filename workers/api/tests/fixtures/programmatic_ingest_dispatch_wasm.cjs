'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { createHash, createHmac } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const { connect } = require('../../../ingest/tests/fixtures/catalogue_postgres_socket.cjs');
const { initiationReceipt } = require('../../../ingest/tests/fixtures/s3_fixture_protocol.cjs');
const { exercise } = require('../../../../scripts/programmatic_ingest_smoke.cjs');

const database = 'nntunev2_staging';
const reader = 'nntune_ingest_session_auth';
const writer = 'nntune_ingest_session_writer';
const origin = 'https://staging.nntune.com';
const bucket = 'nntune-programmatic-fixture-staging';
const library = '938a3758-4438-42b0-8ded-f55b2da22887';
const environment = 'e636d455-26a3-4886-86ef-5be3e2db2859';
const base = `${origin}/v1/ingest/sessions`;
const bearer = `ntk_${'K'.repeat(43)}`;
const pepper = Buffer.alloc(32, 91);
const credential = 'programmatic_fixture_credential';
const keyHmac = createHmac('sha256', pepper).update(bearer).digest('hex');

function seed() {
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  assert.equal(process.env.RUNNER_ENVIRONMENT, 'github-hosted');
  assert.equal(process.env.DATABASE_URL, 'postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci');
  execFileSync('psql', ['-Xwq', '-v', 'ON_ERROR_STOP=1', '-h', '127.0.0.1', '-p', '5432',
    '-U', 'postgres', '-d', database], {
    env: { PATH: process.env.PATH, PGPASSWORD: 'ci-throwaway' },
    input: `BEGIN;
      CREATE ROLE ${reader} LOGIN NOINHERIT PASSWORD 'ci-throwaway';
      CREATE ROLE ${writer} LOGIN NOINHERIT PASSWORD 'ci-throwaway';
      INSERT INTO public.users (id, email, created_at)
        VALUES ('programmatic-fixture-owner', 'programmatic-fixture@example.invalid', 1);
      INSERT INTO public.storage_environments VALUES ('${environment}');
      INSERT INTO public.storage_library_namespaces VALUES ('${library}', '${environment}', 'programmatic-fixture-owner');
      INSERT INTO public.native_rest_credentials
        (id, user_id, key_prefix, key_hmac, pepper_version, scopes, created_at, expires_at, created_from_ip)
        VALUES ('${credential}', 'programmatic-fixture-owner', 'synthetic', '${keyHmac}', 1,
          ARRAY['ingest:submit'], extract(epoch FROM clock_timestamp())::bigint - 10,
          extract(epoch FROM clock_timestamp())::bigint + 300, '127.0.0.1');
      COMMIT;`,
  });
  execFileSync('python3', ['-B', join(__dirname, 'programmatic_ingest_overlay_postgres.py')], {
    stdio: ['ignore', 'inherit', 'inherit'],
  });
}

const production = { database: 'nntunev2_production', reader: 'nntune_ingest_session_auth_production',
  writer: 'nntune_ingest_session_writer_production' };

// The CI step creates nntunev2_production from the migrated template. Install the
// production overlay against its OID with the dedicated production logins.
function seedProduction(oid) {
  const root = join(__dirname, '../../../..');
  const psql = (input) => execFileSync('psql', ['-Xwq', '-v', 'ON_ERROR_STOP=1', '-h', '127.0.0.1', '-p', '5432',
    '-U', 'postgres', '-d', production.database], { env: { PATH: process.env.PATH, PGPASSWORD: 'ci-throwaway' }, input });
  const baseline = execFileSync('python3', ['-B', '-c', `import sys; sys.path.insert(0, ".github/scripts")
from staging_trial_schema import BASELINE
import apply_migration as m
entry = next(e for e in m.load_manifest("migrations/manifest.toml") if e["file"] == BASELINE)
print(BASELINE, entry["sha256"])`], { cwd: root }).toString().trim().split(' ');
  psql(`BEGIN;
    CREATE ROLE ${production.reader} LOGIN NOINHERIT PASSWORD 'ci-throwaway';
    CREATE ROLE ${production.writer} LOGIN NOINHERIT PASSWORD 'ci-throwaway';
    CREATE TABLE public.schema_migrations (file text PRIMARY KEY, sha256 text NOT NULL);
    INSERT INTO public.schema_migrations VALUES ('${baseline[0]}', '${baseline[1]}');
    INSERT INTO public.users (id, email, created_at)
      VALUES ('programmatic-fixture-owner', 'programmatic-fixture@example.invalid', 1);
    INSERT INTO public.storage_environments VALUES ('${environment}');
    INSERT INTO public.storage_library_namespaces VALUES ('${library}', '${environment}', 'programmatic-fixture-owner');
    INSERT INTO public.native_rest_credentials
      (id, user_id, key_prefix, key_hmac, pepper_version, scopes, created_at, expires_at, created_from_ip)
      VALUES ('${credential}', 'programmatic-fixture-owner', 'synthetic', '${keyHmac}', 1,
        ARRAY['ingest:submit'], extract(epoch FROM clock_timestamp())::bigint - 10,
        extract(epoch FROM clock_timestamp())::bigint + 300, '127.0.0.1');
    COMMIT;`);
  psql(execFileSync('python3', ['-B', '-c', `import sys; sys.path.insert(0, ".github/scripts")
from staging_programmatic_ingest_schema import compose
print(compose(".", ".", database="nntunev2_production", production_oid=${Number(oid)})[0])`], { cwd: root }));
}

class Hyperdrive {
  password = 'ci-throwaway';

  constructor(user, t, beforeWrite, name = database) {
    this.database = name;
    this.user = user;
    this.t = t;
    this.beforeWrite = beforeWrite;
  }

  connect() {
    const socket = connect({ hostname: '127.0.0.1', port: 5432 }, { secureTransport: 'off' });
    this.t.after(() => socket.close());
    if (!this.beforeWrite) return { ...socket, opened: Promise.resolve({}) };
    const writer = socket.writable.getWriter();
    const writable = new WritableStream({ write: async (chunk) => {
      await this.beforeWrite(Buffer.from(chunk));
      await writer.write(chunk);
    } });
    return { ...socket, writable, opened: Promise.resolve({}) };
  }
}

module.exports = (dispatch) => {
  test('programmatic Worker authenticates create and replay and fences URL delivery after abort', async (t) => {
    seed();
    const [databaseOid] = (process.env.TRIAL_IDENTITY_OIDS ?? '').split('|');
    assert.match(databaseOid, /^[1-9][0-9]*$/);
    let beforePartLock;
    const env = {
      SUBSONIC_MEASUREMENT_STAGE: 'staging', INGEST_STAGING_ENABLED: 'true',
      NATIVE_REST_PEPPER_BASE64: pepper.toString('base64url'), NATIVE_REST_PEPPER_VERSION: '1',
      PROGRAMMATIC_INGEST_POLICY: JSON.stringify({ environment, library,
        configuration: '76d9de7a-ae9e-4583-8880-7e7b12fe74eb',
        root_version: 'd0805bfc-0850-40bc-af89-e42ce550d2a8',
        credentials: [{ id: credential, hmac_sha256: keyHmac }],
      }),
      PROGRAMMATIC_INGEST_AUTH_DB: new Hyperdrive(reader, t),
      PROGRAMMATIC_INGEST_WRITER_DB: new Hyperdrive(writer, t, async (chunk) => {
        if (chunk.includes('SELECT s.idle_deadline, s.absolute_deadline, s.terminal_reason, i.envelope_bytes')) {
          await beforePartLock?.();
        }
      }),
      PROGRAMMATIC_INGEST_MEDIA_ROOT: '3b'.repeat(32),
      PROGRAMMATIC_INGEST_DATABASE_OID: databaseOid,
      PROGRAMMATIC_INGEST_S3_ORIGIN: 'https://programmatic.fixture.test',
      PROGRAMMATIC_INGEST_S3_BUCKET: bucket,
      PROGRAMMATIC_INGEST_S3_REGION: 'fixture-region',
      PROGRAMMATIC_INGEST_S3_ACCESS_KEY_ID: 'PROGRAMMATICFIXTURE',
      PROGRAMMATIC_INGEST_S3_SECRET_ACCESS_KEY: 'programmatic-fixture-secret',
    };
    const call = async (method, path, expected, body, headers = {}) => {
      const response = await dispatch(new Request(`${base}${path}`, { method,
        headers: { authorization: `Bearer ${bearer}`, 'idempotency-key': 'programmatic-fixture',
          'content-type': 'application/json', ...headers },
        body: body === undefined ? undefined : JSON.stringify(body),
      }), env);
      assert.equal(response.status, expected);
      assert.equal(response.headers.get('cache-control'), 'no-store');
      const payload = await response.json();
      if (expected >= 400) {
        assert.match(payload.request_id, /^[0-9a-f]{16}$/);
        assert.equal(payload.request_id, response.headers.get('x-request-id'));
        assert.ok(response.headers.get('x-trace-id').startsWith(payload.request_id));
        delete payload.request_id;
      }
      return payload;
    };
    const source = { library_id: library, plaintext_bytes: 1,
      plaintext_sha256: '14'.repeat(32), title: 'fixture', artist: 'fixture' };
    for (const oid of [undefined, databaseOid === '1' ? '2' : '1']) {
      const req = new Request(base, { method: 'POST',
        headers: { authorization: `Bearer ${bearer}`, 'content-type': 'application/json' },
        body: JSON.stringify(source),
      });
      const response = await dispatch(req, { ...env, PROGRAMMATIC_INGEST_DATABASE_OID: oid });
      assert.equal(response.status, 503);
      assert.equal(req.bodyUsed, false);
      const { request_id, ...error } = await response.json();
      assert.match(request_id, /^[0-9a-f]{16}$/);
      assert.equal(request_id, response.headers.get('x-request-id'));
      assert.deepEqual(error, { error: 'unavailable' });
    }
    const otherLibrary = 'f45d15d0-18e3-4007-9056-ac48395310f8';
    assert.deepEqual(await call('POST', '', 403, { ...source, library_id: otherLibrary }), { error: 'forbidden' });
    assert.deepEqual(await call('POST', '', 400, source, { 'content-type': 'text/plain' }), { error: 'invalid_request' });
    const issued = await call('POST', '', 201, source);
    assert.ok(/^[0-9a-f]{64}$/.test(issued.file_key));
    assert.ok(/^[0-9a-f]{96}$/.test(issued.media_header));
    assert.equal(issued.ciphertext_bytes, 65);
    assert.equal(issued.part_count, 1);
    const path = `/${issued.session_id}`;
    const replay = await call('POST', '', 200, source);
    assert.deepEqual(replay, { session_id: issued.session_id, state: 'active', expires_at: issued.expires_at });
    assert.deepEqual(await call('GET', path, 200), replay);

    const fetch = t.mock.method(globalThis, 'fetch', (request) => {
      const url = new URL(request.url);
      assert.equal(url.origin, env.PROGRAMMATIC_INGEST_S3_ORIGIN);
      assert.equal(request.method, 'POST');
      assert.equal(url.search, '?uploads=');
      const key = url.pathname.slice(bucket.length + 2);
      assert.match(key, /^media\/[0-9a-f]{32}\/[0-9a-f]{32}$/);
      return Promise.resolve(new Response(`<InitiateMultipartUploadResult><Bucket>${bucket}</Bucket><Key>${key}</Key><UploadId>fixture-id</UploadId></InitiateMultipartUploadResult>`));
    });
    const part = { ciphertext_sha256: Buffer.alloc(32, 7).toString('base64') };
    const signed = await call('POST', `${path}/parts/1`, 200, part);
    assert.equal(new URL(signed.url).origin, env.PROGRAMMATIC_INGEST_S3_ORIGIN);
    assert.deepEqual(signed.headers, { 'content-length': '65', 'x-amz-checksum-sha256': part.ciphertext_sha256 });
    let locks = 0;
    beforePartLock = async () => {
      if (++locks !== 2) return;
      beforePartLock = undefined;
      assert.equal((await call('POST', `${path}/abort`, 200)).state, 'aborted');
    };
    assert.deepEqual(await call('POST', `${path}/parts/1`, 409, part), { error: 'conflict' });
    assert.equal(locks, 2);
    assert.equal(fetch.mock.callCount(), 1);
    fetch.mock.restore();
    await t.test('client-sealed ciphertext completes through the armed dispatcher', async (subtest) => {
      const s3 = mockStorage(subtest, env.PROGRAMMATIC_INGEST_S3_ORIGIN);
      const plaintext = readFileSync(join(__dirname, '../../../../fixtures/synthetic-flac/private-staging/tone-b.flac'));
      const result = await exercise({
        sendApi: (request) => dispatch(request, env), sendS3: s3, base: origin,
        origin: env.PROGRAMMATIC_INGEST_S3_ORIGIN, bucket, bearer, library, plaintext, checkAbort: true,
      });
      assert.equal(result.state, 'completed');
      assert.equal(s3.mock.callCount(), 9);
    });
  });

  test('armed production Worker opens only the production database with production logins', async (t) => {
    const oid = process.env.PROGRAMMATIC_PRODUCTION_OID ?? '';
    assert.match(oid, /^[1-9][0-9]*$/);
    seedProduction(oid);
    const env = {
      RP_ORIGIN: 'https://nntune.com', PROGRAMMATIC_INGEST_PRODUCTION_ENABLED: 'true',
      NATIVE_REST_PEPPER_BASE64: pepper.toString('base64url'), NATIVE_REST_PEPPER_VERSION: '1',
      PROGRAMMATIC_INGEST_POLICY: JSON.stringify({ environment, library,
        configuration: '76d9de7a-ae9e-4583-8880-7e7b12fe74eb',
        root_version: 'd0805bfc-0850-40bc-af89-e42ce550d2a8',
        credentials: [{ id: credential, hmac_sha256: keyHmac }],
      }),
      PROGRAMMATIC_INGEST_AUTH_DB: new Hyperdrive(production.reader, t, undefined, production.database),
      PROGRAMMATIC_INGEST_WRITER_DB: new Hyperdrive(production.writer, t, undefined, production.database),
      PROGRAMMATIC_INGEST_MEDIA_ROOT: '3b'.repeat(32), PROGRAMMATIC_INGEST_DATABASE_OID: oid,
      PROGRAMMATIC_INGEST_S3_BUCKET: 'nntune-prod', PROGRAMMATIC_INGEST_S3_ORIGIN: 'https://s3.kofra.app',
      PROGRAMMATIC_INGEST_S3_REGION: 'us-east-1', KOFRA_S3_RW_ACCESS_KEY_ID: 'PROGRAMMATICFIXTURE',
      KOFRA_S3_RW_SECRET_ACCESS_KEY: 'programmatic-fixture-secret',
    };
    const source = { library_id: library, plaintext_bytes: 1,
      plaintext_sha256: '15'.repeat(32), title: 'fixture', artist: 'fixture' };
    const create = (variant) => {
      const req = new Request('https://nntune.com/v1/ingest/sessions', { method: 'POST',
        headers: { authorization: `Bearer ${bearer}`, 'content-type': 'application/json',
          'idempotency-key': 'programmatic-production-fixture' },
        body: JSON.stringify(source),
      });
      return dispatch(req, { ...env, ...variant }).then(response => ({ req, response }));
    };
    // Each identity element is varied alone; every refusal happens before the body is read.
    for (const variant of [
      { PROGRAMMATIC_INGEST_AUTH_DB: new Hyperdrive(reader, t, undefined, production.database) },
      { PROGRAMMATIC_INGEST_AUTH_DB: new Hyperdrive(production.reader, t, undefined, database) },
      { PROGRAMMATIC_INGEST_DATABASE_OID: oid === '1' ? '2' : '1' },
      { INGEST_STAGING_ENABLED: 'true' },
    ]) {
      const { req, response } = await create(variant);
      assert.equal(req.bodyUsed, false);
      assert.ok([404, 503].includes(response.status));
      assert.equal(response.headers.get('cache-control'), 'no-store');
    }
    const { response } = await create({});
    assert.equal(response.status, 201);
    const issued = await response.json();
    assert.ok(/^[0-9a-f]{64}$/.test(issued.file_key));
  });
};

function mockStorage(t, origin) {
  const checksum = (bytes) => createHash('sha256').update(bytes).digest('base64');
  const etag = '"fixture-etag"';
  let mediaKey, wire, sidecar;
  return t.mock.method(globalThis, 'fetch', async (request) => {
    const url = new URL(request.url);
    assert.equal(url.origin, origin);
    assert.ok(url.pathname.startsWith(`/${bucket}/`));
    const key = url.pathname.slice(bucket.length + 2);
    const query = url.searchParams;
    const method = request.method;
    if (method === 'PUT' && query.has('X-Amz-Signature')) {
      assert.equal(request.headers.has('authorization'), false);
      assert.equal(request.headers.has('cookie'), false);
      assert.equal(query.get('X-Amz-SignedHeaders'), 'content-length;host;x-amz-checksum-sha256');
      assert.equal(query.get('partNumber'), '1');
      assert.equal(query.get('uploadId'), 'fixture-id');
      assert.equal(key, mediaKey);
      wire = Buffer.from(await request.arrayBuffer());
      assert.equal(request.headers.get('content-length'), String(wire.length));
      assert.equal(request.headers.get('x-amz-checksum-sha256'), checksum(wire));
      assert.notEqual(wire.subarray(0, 4).toString(), 'fLaC');
      return new Response(null, { headers: { etag, 'x-amz-checksum-sha256': checksum(wire) } });
    }
    assert.match(request.headers.get('authorization'), /^AWS4-HMAC-SHA256 /);
    if (method === 'POST' && query.has('uploads')) {
      assert.match(key, /^media\/[0-9a-f]{32}\/[0-9a-f]{32}$/);
      assert.equal(mediaKey, undefined);
      mediaKey = key;
      return new Response(initiationReceipt(bucket, key, 'fixture-id'));
    }
    if (query.has('part-number-marker')) {
      assert.equal(method, 'GET');
      assert.equal(key, mediaKey);
      assert.equal(query.get('uploadId'), 'fixture-id');
      assert.equal(query.get('part-number-marker'), '0');
      return new Response(`<ListPartsResult><Bucket>${bucket}</Bucket><Key>${key}</Key><UploadId>fixture-id</UploadId><PartNumberMarker>0</PartNumberMarker><IsTruncated>false</IsTruncated><Part><PartNumber>1</PartNumber><ETag>&quot;fixture-etag&quot;</ETag><Size>${wire.length}</Size><ChecksumSHA256>${checksum(wire)}</ChecksumSHA256></Part></ListPartsResult>`);
    }
    if (method === 'POST') {
      assert.equal(key, mediaKey);
      assert.equal(query.get('uploadId'), 'fixture-id');
      assert.ok((await request.text()).includes(`<ChecksumSHA256>${checksum(wire)}</ChecksumSHA256>`));
      const composite = checksum(Buffer.from(checksum(wire), 'base64'));
      return new Response(`<CompleteMultipartUploadResult><Bucket>${bucket}</Bucket><Key>${key}</Key><ChecksumSHA256>${composite}-1</ChecksumSHA256></CompleteMultipartUploadResult>`,
        { headers: { 'x-amz-version-id': 'fixture-media-version' } });
    }
    if (key === mediaKey) {
      assert.equal(query.get('versionId'), 'fixture-media-version');
      assert.ok(method === 'GET' || method === 'HEAD');
      return new Response(method === 'GET' ? wire : null,
        { headers: { 'content-length': String(wire.length), 'x-amz-version-id': 'fixture-media-version' } });
    }
    assert.match(key, /^media-digests\/[0-9a-f]{32}\/[0-9a-f]{32}\/[0-9a-f]{32}\/00000000$/);
    if (method === 'PUT') {
      sidecar = Buffer.from(await request.arrayBuffer());
      assert.equal(request.headers.get('x-amz-checksum-sha256'), checksum(sidecar));
      return new Response(null, { headers: { 'x-amz-version-id': 'fixture-sidecar-version' } });
    }
    assert.equal(method, 'GET');
    assert.equal(query.get('versionId'), 'fixture-sidecar-version');
    return new Response(sidecar, { headers: {
      'content-length': String(sidecar.length), 'x-amz-version-id': 'fixture-sidecar-version',
    } });
  });
}
