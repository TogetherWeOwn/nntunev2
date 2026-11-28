'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { createHmac } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const { connect } = require('../../../ingest/tests/fixtures/catalogue_postgres_socket.cjs');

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
  const fixtureGrants = readFileSync(join(__dirname, 'ingest_session_writer_grants.sql'), 'utf8')
    .replaceAll('upload_fixture_writer', writer);
  const checksumSchema = readFileSync(join(__dirname, '../../src/ingest_session_part_schema.sql'), 'utf8');
  execFileSync('psql', ['-Xwq', '-v', 'ON_ERROR_STOP=1', '-h', '127.0.0.1', '-p', '5432',
    '-U', 'postgres', '-d', database], {
    env: { PATH: process.env.PATH, PGPASSWORD: 'ci-throwaway' },
    input: `BEGIN;
      CREATE ROLE ${reader} LOGIN NOINHERIT PASSWORD 'ci-throwaway';
      CREATE ROLE ${writer} LOGIN NOINHERIT PASSWORD 'ci-throwaway';
      SELECT pg_catalog.to_regclass('public.ingest_session_part_checksums') IS NULL AS install_checksums \\gset
      \\if :install_checksums
      ${checksumSchema}
      \\endif
      ${fixtureGrants}
      GRANT SELECT ON public.native_rest_credentials TO ${reader};
      GRANT SELECT (envelope_bytes), INSERT ON public.storage_object_intents TO ${writer};
      GRANT SELECT, INSERT ON public.storage_object_envelope_intents TO ${writer};
      GRANT SELECT (object_id, plaintext_sha256), INSERT ON public.storage_plaintext_digest_claim_intents TO ${writer};
      GRANT SELECT, INSERT ON public.ingest_session_part_checksums TO ${writer};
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
}

class Hyperdrive {
  database = database;
  password = 'ci-throwaway';

  constructor(user, t, beforeWrite) {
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
      return response.json();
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
      assert.deepEqual(await response.json(), { error: 'unavailable' });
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
  });
};
