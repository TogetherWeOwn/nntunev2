'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const { connect } = require('../../../ingest/tests/fixtures/catalogue_postgres_socket.cjs');

const database = 'nntunev2_staging';
const writer = 'programmatic_completion_fixture_writer';
const origin = 'https://fixture.test:8443';
const bucket = 'completion-fixture-staging';
const mediaVersion = 'fixture-media-version';
const pageVersion = 'fixture-page-version';
const sha = (bytes) => createHash('sha256').update(bytes).digest();
const modes = ['unopened', 'provider-integrity', 'authentication', 'envelope-authentication',
  'invalid-media', 'wire-header', 'reserved', 'late-revoke', 'busy', 'fulfilment'];

function id(fill) {
  const raw = Buffer.alloc(16, fill);
  raw[6] = 0x40;
  raw[8] = 0x80;
  const hex = raw.toString('hex');
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join('-');
}

function seed() {
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  assert.equal(process.env.RUNNER_ENVIRONMENT, 'github-hosted');
  assert.equal(process.env.DATABASE_URL, 'postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci');
  const grants = ['writer', 'caller', 'reuse'].map(kind =>
    readFileSync(join(__dirname, `ingest_session_${kind}_grants.sql`), 'utf8')
      .replaceAll('upload_fixture_writer', writer)).join('\n');
  const namespaces = modes.map((_, index) => `
    INSERT INTO public.storage_environments VALUES ('${id(31 + index)}');
    INSERT INTO public.storage_library_namespaces VALUES
      ('${id(41 + index)}', '${id(31 + index)}', ${modes[index] === 'fulfilment' ? "NULL" : "'programmatic-composition-fixture'"});
  `).join('\n');
  execFileSync('psql', ['-Xwq', '-v', 'ON_ERROR_STOP=1', '-h', '127.0.0.1', '-p', '5432',
    '-U', 'postgres', '-d', database], {
    env: { PATH: process.env.PATH, PGPASSWORD: 'ci-throwaway' },
    input: `BEGIN;
      CREATE ROLE ${writer} LOGIN NOINHERIT PASSWORD 'ci-throwaway';
      ${grants}
      GRANT SELECT (envelope_bytes), INSERT ON public.storage_object_intents TO ${writer};
      GRANT INSERT ON public.storage_object_envelope_intents TO ${writer};
      GRANT SELECT, INSERT ON public.storage_plaintext_digest_claim_intents TO ${writer};
      GRANT SELECT, INSERT ON public.ingest_session_part_checksums TO ${writer};
      GRANT SELECT, INSERT, UPDATE (validation_started, verification_state) ON public.ingest_session_completion_claims TO ${writer};
      GRANT INSERT, UPDATE (object_id, generation, expires_at) ON public.storage_digest_reservations TO ${writer};
      GRANT INSERT ON public.storage_digest_map_intents, public.storage_digest_map_page_intents TO ${writer};
      GRANT EXECUTE ON FUNCTION public.store_storage_digest_candidate(uuid, uuid, uuid, uuid, bigint, bytea[]) TO ${writer};
      ${readFileSync(join(__dirname, 'storage_s3_locator_schema.sql'), 'utf8')}
      ${readFileSync(join(__dirname, '../../../ingest/tests/fixtures/catalogue_source_schema.sql'), 'utf8')}
      GRANT SELECT, INSERT ON public.storage_s3_locator_intents, public.catalogue_s3_sources,
        public.storage_validated_digest_references TO ${writer};
      GRANT SELECT ON public.storage_validated_digest_winners, public.storage_digest_map_intents,
        public.storage_digest_inventory_intents, public.storage_library_namespaces,
        public.users, public.ingest_jobs, public.tracks TO ${writer};
      GRANT UPDATE (source_job_id, accepted_seq, object_id) ON public.catalogue_s3_sources TO ${writer};
      GRANT UPDATE (object_id) ON public.storage_validated_digest_winners TO ${writer};
      GRANT INSERT (release_id, medium_no, track_no, mbid, title, duration_ms) ON public.tracks TO ${writer};
      GRANT EXECUTE ON FUNCTION public.lock_storage_digest_winner(uuid, uuid, bytea, bigint, uuid, uuid, uuid),
        public.attach_storage_digest_reference(uuid, uuid, bytea, bigint, uuid, uuid, uuid, uuid, timestamptz) TO ${writer};
      GRANT UPDATE (id) ON public.users, public.ingest_jobs, public.tracks TO ${writer};
      GRANT INSERT (id, user_id, idempotency_key, status) ON public.ingest_jobs TO ${writer};
      INSERT INTO public.users (id, email, created_at, role)
        VALUES ('programmatic-composition-fixture', 'programmatic-composition@example.invalid', 1, 'admin');
      ${namespaces}
      COMMIT;`,
  });
}

class Hyperdrive {
  database = database;
  user = writer;
  password = 'ci-throwaway';

  constructor(t) { this.t = t; }

  connect() {
    const socket = connect({ hostname: '127.0.0.1', port: 5432 }, { secureTransport: 'off' });
    this.t.after(() => socket.close());
    return { ...socket, opened: Promise.resolve({}) };
  }
}

module.exports = (complete) => {
  test('programmatic completion performs scoped provider recovery and guarded digest admission', { timeout: 120_000 }, async (t) => {
    seed();
    const [databaseOid] = (process.env.TRIAL_IDENTITY_OIDS ?? '').split('|');
    assert.match(databaseOid, /^[1-9][0-9]*$/);
    for (const [index, mode] of modes.entries()) {
      await t.test(mode, { timeout: 30_000 }, async (subtest) => {
        let mediaKey, wire, sidecar, marker;
        let revocationVisible = false;
        const calls = [];
        const fetch = subtest.mock.method(globalThis, 'fetch', async request => {
          const url = new URL(request.url);
          assert.equal(url.origin, origin);
          const object = url.pathname.slice(bucket.length + 2);
          assert.ok(url.pathname.startsWith(`/${bucket}/`));
          const query = url.searchParams;
          calls.push([request.method, url.search]);
          const resultHeaders = {
            'content-length': String(wire.length), 'x-amz-version-id': mediaVersion,
          };
          if (request.method === 'POST' && query.has('uploads')) {
            assert.equal(object, mediaKey);
            marker = request.headers.get('x-amz-meta-nntune-completion');
            assert.match(marker, /^[a-f0-9]{64}$/);
            return new Response(`<InitiateMultipartUploadResult><Bucket>${bucket}</Bucket><Key>${mediaKey}</Key><UploadId>fixture-id</UploadId></InitiateMultipartUploadResult>`);
          }
          const checksum = sha(wire);
          const composite = `${sha(checksum).toString('base64')}-1`;
          if (request.method === 'GET' && query.has('part-number-marker')) {
            assert.equal(object, mediaKey);
            assert.equal(query.get('uploadId'), 'fixture-id');
            assert.equal(query.get('part-number-marker'), '0');
            return new Response(`<ListPartsResult><Bucket>${bucket}</Bucket><Key>${mediaKey}</Key><UploadId>fixture-id</UploadId><PartNumberMarker>0</PartNumberMarker><IsTruncated>false</IsTruncated><Part><PartNumber>1</PartNumber><ETag>&quot;fixture-etag&quot;</ETag><Size>${wire.length}</Size><ChecksumSHA256>${checksum.toString('base64')}</ChecksumSHA256></Part></ListPartsResult>`);
          }
          if (request.method === 'POST' && query.has('uploadId')) {
            assert.equal(object, mediaKey);
            assert.equal(query.get('uploadId'), 'fixture-id');
            assert.match(await request.text(), /<PartNumber>1<\/PartNumber>/);
            return new Response(`<CompleteMultipartUploadResult><Bucket>${bucket}</Bucket><Key>${mediaKey}</Key><ChecksumSHA256>${composite}</ChecksumSHA256></CompleteMultipartUploadResult>`, { headers: { 'x-amz-version-id': mediaVersion } });
          }
          if (request.method === 'HEAD') {
            assert.equal(object, mediaKey);
            if (!query.has('versionId')) {
              assert.ok(['busy', 'reserved'].includes(mode));
              return new Response(null, { headers: { ...resultHeaders, 'x-amz-checksum-sha256': composite,
                'x-amz-checksum-type': 'COMPOSITE', 'x-amz-meta-nntune-completion': marker } });
            }
            assert.equal(query.get('versionId'), mediaVersion);
            return new Response(null, { headers: resultHeaders });
          }
          if (request.method === 'GET' && object === mediaKey) {
            assert.equal(query.get('versionId'), mediaVersion);
            const body = Buffer.from(wire);
            if (mode === 'provider-integrity') body[48] ^= 1;
            return new Response(body, { headers: resultHeaders });
          }
          assert.match(object, /^media-digests\/[a-f0-9]{32}\/[a-f0-9]{32}\/[a-f0-9]{32}\/00000000$/);
          if (request.method === 'PUT') {
            assert.ok(['busy', 'late-revoke', 'fulfilment'].includes(mode));
            sidecar = Buffer.from(await request.arrayBuffer());
            return new Response(null, { headers: { 'x-amz-version-id': pageVersion } });
          }
          assert.equal(request.method, 'GET');
          assert.equal(query.get('versionId'), pageVersion);
          if (mode === 'late-revoke') revocationVisible = true;
          return new Response(sidecar, { headers: { 'x-amz-version-id': pageVersion, 'content-length': String(sidecar.length) } });
        });
        await complete({
          COMPLETION_FIXTURE_DB: new Hyperdrive(subtest),
          PRIVATE_TRIAL_DATABASE_OID: databaseOid,
        }, mode, index, (key, bytes) => {
          mediaKey = key;
          wire = Buffer.from(bytes);
        }, () => revocationVisible);
        if (mode === 'unopened') assert.equal(fetch.mock.callCount(), 0);
        const recover = ['busy', 'reserved'].includes(mode);
        assert.equal(calls.filter(([method, query]) => method === 'POST' && query === '?uploadId=fixture-id').length,
          ['unopened', 'reserved'].includes(mode) ? 0 : 1);
        assert.equal(calls.filter(([method, query]) => method === 'HEAD' && query === '').length, recover ? 1 : 0);
        if (mode === 'reserved') assert.ok(calls.every(([method]) => method !== 'GET'));
        if (mode === 'envelope-authentication') {
          assert.ok(calls.every(([method, query]) => method !== 'GET' || query.includes('part-number-marker')));
        }
      });
    }
  });
};
