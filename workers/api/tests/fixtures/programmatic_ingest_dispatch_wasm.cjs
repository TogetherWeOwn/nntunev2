'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { createHash, createHmac } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const { connect } = require('../../../ingest/tests/fixtures/catalogue_postgres_socket.cjs');
const { initiationReceipt } = require('../../../ingest/tests/fixtures/s3_fixture_protocol.cjs');
const { exercise, partReceipt, partTarget, selectTarget } = require('../../../../scripts/programmatic_ingest_smoke.cjs');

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

// Privileged fixture writes run only against the hosted runner's disposable PostgreSQL.
function requireDisposableRunner() {
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  assert.equal(process.env.RUNNER_ENVIRONMENT, 'github-hosted');
  assert.equal(process.env.DATABASE_URL, 'postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci');
}

function seed() {
  requireDisposableRunner();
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

const AUTHORITY_COLUMNS = 'id, user_id, label, key_prefix, key_hmac, pepper_version, scopes, created_at, ' +
  'expires_at, revoked_at, created_from_ip, last_used_at';

// The CI step creates nntunev2_production from the migrated template. Install the
// production overlay against its OID with the dedicated production logins. Each
// crossed login also receives the authority read in the other database, so only
// the identity probe can refuse it.
function seedProduction(oid) {
  requireDisposableRunner();
  const root = join(__dirname, '../../../..');
  const psql = (name, input) => execFileSync('psql', ['-Xwq', '-v', 'ON_ERROR_STOP=1', '-h', '127.0.0.1', '-p', '5432',
    '-U', 'postgres', '-d', name], { env: { PATH: process.env.PATH, PGPASSWORD: 'ci-throwaway' }, input });
  const baseline = execFileSync('python3', ['-B', '-c', `import sys; sys.path.insert(0, ".github/scripts")
from staging_trial_schema import BASELINE
import apply_migration as m
entry = next(e for e in m.load_manifest("migrations/manifest.toml") if e["file"] == BASELINE)
print(BASELINE, entry["sha256"])`], { cwd: root }).toString().trim().split(' ');
  const login = (role) => `DO $role$ BEGIN
      IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = '${role}') THEN
        CREATE ROLE ${role} LOGIN NOINHERIT PASSWORD 'ci-throwaway';
      END IF;
    END $role$;`;
  psql(production.database, `BEGIN;
    DO $target$ BEGIN
      IF NOT EXISTS (SELECT FROM pg_catalog.pg_database
                     WHERE datname = pg_catalog.current_database() AND oid = ${Number(oid)}) THEN
        RAISE EXCEPTION 'unexpected fixture database';
      END IF;
    END $target$;
    ${login(production.reader)} ${login(production.writer)} ${login(reader)}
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
    GRANT SELECT (${AUTHORITY_COLUMNS}) ON public.native_rest_credentials TO ${reader};
    COMMIT;`);
  psql(production.database, execFileSync('python3', ['-B', '-c', `import sys; sys.path.insert(0, ".github/scripts")
from staging_programmatic_ingest_schema import compose
print(compose(".", ".", database="nntunev2_production", production_oid=${Number(oid)})[0])`], { cwd: root }));
  psql(database, `GRANT SELECT (${AUTHORITY_COLUMNS}) ON public.native_rest_credentials TO ${production.reader};`);
}

class Hyperdrive {
  password = 'ci-throwaway';

  constructor(user, t, beforeWrite, name = database) {
    this.database = name;
    this.user = user;
    this.t = t;
    this.beforeWrite = beforeWrite;
  }

  connections = 0;
  sent = '';

  connect() {
    this.connections += 1;
    const socket = connect({ hostname: '127.0.0.1', port: 5432 }, { secureTransport: 'off' });
    this.t.after(() => socket.close());
    const writer = socket.writable.getWriter();
    const writable = new WritableStream({ write: async (chunk) => {
      this.sent += Buffer.from(chunk).toString('latin1');
      await this.beforeWrite?.(Buffer.from(chunk));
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
      NNTUNE_STAGE: 'staging', INGEST_STAGING_ENABLED: 'true',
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
    await t.test('a file the library already holds is refused by name', async (subtest) => {
      const plaintext = readFileSync(join(__dirname, '../../../../fixtures/synthetic-flac/admin-upload/fixture-1.flac'));
      const replies = [];
      const upload = (sendS3) => exercise({
        sendApi: async (request) => {
          const response = await dispatch(request, env);
          const { error } = await response.clone().json();
          if (request.url.endsWith('/complete')) replies.push([response.status, error]);
          return response;
        },
        sendS3, base: origin, origin: env.PROGRAMMATIC_INGEST_S3_ORIGIN, bucket, bearer, library, plaintext,
      });
      const first = mockStorage(subtest, env.PROGRAMMATIC_INGEST_S3_ORIGIN);
      assert.equal((await upload(first)).state, 'completed');
      first.mock.restore();
      replies.length = 0;
      await assert.rejects(upload(mockStorage(subtest, env.PROGRAMMATIC_INGEST_S3_ORIGIN)));
      assert.deepEqual(replies, [[409, 'already_stored']]);
    });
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
    await t.test('a cancelled upload leaves its file free for a new session', async (subtest) => {
      const plaintext = readFileSync(join(__dirname, '../../../../fixtures/synthetic-flac/private-staging/tone-a.flac'));
      const steps = [];
      const upload = (sendS3) => exercise({
        sendApi: (request) => dispatch(request, env), sendS3, base: origin,
        origin: env.PROGRAMMATIC_INGEST_S3_ORIGIN, bucket, bearer, library, plaintext,
        report: ({ step }) => steps.push(step),
      });
      const broken = mockStorage(subtest, env.PROGRAMMATIC_INGEST_S3_ORIGIN, { sidecarStatus: 500 });
      await assert.rejects(upload(broken), /^Error: complete HTTP 503, expected 200$/);
      assert.equal(steps.at(-1), 'abort failed exercise');
      broken.mock.restore();
      const result = await upload(mockStorage(subtest, env.PROGRAMMATIC_INGEST_S3_ORIGIN));
      assert.equal(result.state, 'completed');
    });
  });

  test('verifier defaults to staging only when the target is unset', () => {
    assert.equal(selectTarget({}).base, 'https://staging.nntune.com');
    assert.equal(selectTarget({ RANK158_TARGET: 'production' }).base, 'https://nntune.com');
    for (const name of ['', 'Production', 'prod', 'constructor']) {
      assert.throws(() => selectTarget({ RANK158_TARGET: name }), /known target/);
    }
  });

  test('verifier accepts an absent checksum echo only from Kofra', () => {
    const checksum = Buffer.alloc(32, 7).toString('base64');
    const receipt = (headers, status = 200) => new Response(null, { status, headers: { etag: '"part-1"', ...headers } });
    for (const name of ['nntune-prod', 'nntune-staging']) {
      assert.ok(partReceipt(receipt({}), { bucket: name, checksum }));
      assert.ok(partReceipt(receipt({ 'x-amz-checksum-sha256': checksum }), { bucket: name, checksum }));
      assert.ok(!partReceipt(receipt({ 'x-amz-checksum-sha256': 'A'.repeat(43) + '=' }), { bucket: name, checksum }));
      assert.ok(!partReceipt(receipt({}, 201), { bucket: name, checksum }));
    }
    assert.ok(!partReceipt(receipt({}), { bucket, checksum }));
    assert.ok(partReceipt(receipt({ 'x-amz-checksum-sha256': checksum }), { bucket, checksum }));
    assert.ok(!partReceipt(new Response(null, { status: 200 }), { bucket: 'nntune-prod', checksum }));
  });

  test('verifier admits only each bucket family part key shape', () => {
    const session = '12345678-1234-4123-8123-123456789abc';
    const generation = 'a'.repeat(32);
    const address = 'b'.repeat(64);
    const origin = 'https://s3.kofra.app';
    const url = (name, tail) => new URL(`${origin}/${name}/media/${session.replaceAll('-', '')}/${tail}`);
    for (const name of ['nntune-prod', 'nntune-staging']) {
      assert.ok(partTarget(url(name, `${generation}/${address}`), { origin, bucket: name, session }));
      assert.ok(!partTarget(url(name, generation), { origin, bucket: name, session }));
    }
    assert.ok(partTarget(url(bucket, generation), { origin, bucket, session }));
    assert.ok(!partTarget(url(bucket, `${generation}/${address}`), { origin, bucket, session }));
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
    const stagingOid = (process.env.TRIAL_IDENTITY_OIDS ?? '').split('|')[0];
    assert.match(stagingOid, /^[1-9][0-9]*$/);
    // Each identity element is varied alone. The probe runs, refuses before the
    // authority query and leaves the body unread.
    for (const [auth, variant] of [
      [new Hyperdrive(reader, t, undefined, production.database), {}],
      [new Hyperdrive(production.reader, t, undefined, database), { PROGRAMMATIC_INGEST_DATABASE_OID: stagingOid }],
      [new Hyperdrive(production.reader, t, undefined, production.database),
        { PROGRAMMATIC_INGEST_DATABASE_OID: stagingOid }],
    ]) {
      const { req, response } = await create({ ...variant, PROGRAMMATIC_INGEST_AUTH_DB: auth });
      assert.equal(response.status, 503);
      assert.equal((await response.json()).error, 'unavailable');
      assert.equal(req.bodyUsed, false);
      assert.equal(auth.connections, 1);
      assert.ok(auth.sent.includes('pg_catalog.pg_database'));
      assert.ok(!auth.sent.includes('native_rest_credentials'));
    }
    // A present staging arm or stage marker of any type beside the production arm opens nothing.
    for (const extra of [{ INGEST_STAGING_ENABLED: 'true' }, { INGEST_STAGING_ENABLED: 'false' },
      { INGEST_STAGING_ENABLED: false }, { NNTUNE_STAGE: true },
      { NNTUNE_STAGE: null }, { NNTUNE_STAGE: '' }]) {
      const auth = new Hyperdrive(production.reader, t, undefined, production.database);
      const writer = new Hyperdrive(production.writer, t, undefined, production.database);
      const { req, response } = await create({ ...extra, PROGRAMMATIC_INGEST_AUTH_DB: auth,
        PROGRAMMATIC_INGEST_WRITER_DB: writer });
      assert.equal(response.status, 404);
      assert.equal((await response.json()).error, 'not_found');
      assert.equal(req.bodyUsed, false);
      assert.equal(auth.connections + writer.connections, 0);
    }
    const { response } = await create({});
    assert.equal(response.status, 201);
    const issued = await response.json();
    assert.ok(/^[0-9a-f]{64}$/.test(issued.file_key));
  });
};

function mockStorage(t, origin, { sidecarStatus = 200 } = {}) {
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
      if (sidecarStatus !== 200) return new Response(null, { status: sidecarStatus });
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
