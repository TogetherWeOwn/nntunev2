'use strict';

// The owner's album upload route through the real dispatcher, on a preview-shaped database: only the
// freshly signed-in owner's upload is ever read.

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { createHmac } = require('node:crypto');
const { readdirSync, readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');

const root = join(__dirname, '../../../..');
const site = 'ts-nntunev2-pr9';
const database = `${site}-db`;
const runtime = `${site}-runtime`;
const host = `${site}-web.fixture.workers.dev`;
const origin = `https://${host}`;
const storage = 'https://storage.fixture.test';
const bucket = 'nntunev2-preview-private';
const password = 'ci-throwaway';
const key = Buffer.alloc(32, 83);
const pepper = Buffer.alloc(32, 84);
const bearer = `ntk_${'A'.repeat(43)}`;
const keyHmac = createHmac('sha256', pepper).update(bearer).digest('hex');
const id = (n) => `a1b0a1b0-0000-4000-8000-0000000000${n}`;
const [release, songs] = [id(10), [id(11), id(12)]];
const tones = ['a', 'b'].map((name) =>
  readFileSync(join(root, `fixtures/synthetic-flac/private-staging/tone-${name}.flac`)));

function seed(port, now) {
  const psql = (name, args, input) => execFileSync('psql', ['-XqAtw', '-h', '127.0.0.1', '-p', String(port),
    '-U', 'postgres', '-d', name, '-v', 'ON_ERROR_STOP=1', ...args], {
    env: { PATH: process.env.PATH, PGPASSWORD: password, PGOPTIONS: '-c search_path=public,pg_catalog' },
    input, stdio: ['pipe', 'pipe', 'pipe'],
  }).toString().trim();
  psql('postgres', ['-c', `CREATE DATABASE "${database}" TEMPLATE template0`,
    '-c', `CREATE ROLE "${runtime}" LOGIN NOINHERIT PASSWORD '${password}'`]);
  const migrations = readdirSync(join(root, 'migrations')).filter((name) => name.endsWith('.sql')).sort();
  psql(database, migrations.flatMap((name) => ['-f', join(root, 'migrations', name)]));
  // The disposable database has no deployment overlay. Install the same storage schemas
  // and a local coordinator for the upload, without invoking any deployment tooling.
  const schemas = [
    'workers/api/tests/fixtures/storage_s3_locator_schema.sql',
    'workers/ingest/tests/fixtures/catalogue_source_schema.sql',
    'workers/api/src/private_library_schema.sql',
    'workers/api/src/ingest_session_part_schema.sql',
    'workers/api/src/ingest_session_completion_schema.sql',
    'containers/mb-import/tests/placement_fixture.sql',
    'containers/mb-import/tests/placement_claim_binding.sql',
    'workers/api/tests/fixtures/fulfilment_import_pending_views.sql',
  ];
  psql(database, schemas.flatMap((name) => ['-f', join(root, name)]));
  psql(database, ['-c', `ALTER TABLE public.nntune_placement_claims_v1 ADD CHECK (publisher = '${id(31).replaceAll('-', '')}');
    UPDATE public.nntune_placement_gate_v1 SET offline = false WHERE singleton AND installed;`]);
  const job = JSON.stringify({
    request_id: 'album-request', target: { kind: 'release', mbid: release }, origin: 'human', priority: 100,
    state: { state: 'failed', reason: 'not_on_source' }, attempts: 0, due_at: 0, created_at: now, updated_at: now,
    version: 0, last_error: null,
  });
  psql(database, ['-1', '-f', '-'], `
    GRANT USAGE ON SCHEMA public TO "${runtime}";
    GRANT ALL ON ALL TABLES IN SCHEMA public TO "${runtime}";
    GRANT ALL ON ALL SEQUENCES IN SCHEMA public TO "${runtime}";
    GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA public TO "${runtime}";
    INSERT INTO users (id, email, role, created_at) VALUES
      ('album-owner', 'album-owner@example.test', 'admin', ${now}),
      ('album-admin', 'album-admin@example.test', 'admin', ${now}),
      ('album-member', 'album-member@example.test', 'member', ${now});
    INSERT INTO sessions (id, user_id, created_at, expires_at) VALUES
      ('owner-fresh', 'album-owner', ${now}, ${now + 900}),
      ('owner-stale', 'album-owner', ${now - 601}, ${now + 900}),
      ('admin-fresh', 'album-admin', ${now}, ${now + 900}),
      ('member-fresh', 'album-member', ${now}, ${now + 900});
    INSERT INTO storage_environments (id) VALUES ('${id(31)}');
    INSERT INTO storage_library_namespaces (id, environment_id, owner_id) VALUES ('${id(32)}', '${id(31)}', NULL);
    INSERT INTO native_rest_credentials
      (id, user_id, label, key_prefix, key_hmac, pepper_version, scopes, created_at, expires_at, created_from_ip)
      VALUES ('album-credential', 'album-owner', 'fixture', 'ntk_AAAA', '${keyHmac}', 1, ARRAY['ingest:submit'],
        ${now - 60}, ${now + 900}, 'fixture');
    INSERT INTO mb_artist (mbid, name) VALUES ('${id(40)}', 'Synthetic Artist');
    INSERT INTO mb_release_group (mbid, name) VALUES ('${id(41)}', 'Synthetic Album');
    INSERT INTO mb_release (mbid, artist_mbid, title, release_group_mbid, year)
      VALUES ('${release}', '${id(40)}', 'Synthetic Album', '${id(41)}', 2024);
    INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES
      ('${songs[0]}', '${release}', 'Tone A', 14000), ('${songs[1]}', '${release}', 'Tone B', 14000);
    INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
      ('${release}', '${songs[0]}', 1, 1), ('${release}', '${songs[1]}', 1, 2);
    INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at)
      VALUES ('album-request', 'release', '${release}', 'Synthetic Album', ${now});
    INSERT INTO track_request_supporters VALUES ('album-request', 'album-member', ${now});
    INSERT INTO fulfilment_jobs (request_id, job, holds_slot) VALUES ('album-request', '${job}', false);
    INSERT INTO fulfilment_job_requests (request_id, job_id) VALUES ('album-request', 'album-request');`);
  const oid = psql(database, ['-c', 'SELECT oid FROM pg_database WHERE datname = current_database()']);
  return { oid };
}

/** `fixture()` returns the disposable server's `port` and the `connect` the Worker's sockets use. */
module.exports = (dispatch, fixture) => {
  test('an owner album upload is authorised before its body is read', { timeout: 120_000 }, async (t) => {
    const { port, connect } = fixture();
    const now = Math.floor(Date.now() / 1000);
    const { oid } = seed(port, now);
    class Hyperdrive {
      host = '127.0.0.1';
      port = port;
      user = runtime;
      database = database;
      password = password;
      connectionString = `postgresql://${runtime}:${password}@127.0.0.1:${port}/${database}?sslmode=disable`;
      connect() {
        const socket = connect({ hostname: '127.0.0.1', port }, { secureTransport: 'off' });
        t.after(() => socket.close());
        return { ...socket, opened: Promise.resolve({}) };
      }
    }
    const env = {
      HYPERDRIVE_CACHING_DISABLED: '1', RP_ID: host, RP_ORIGIN: origin, TEST_SITE_ORIGIN: origin,
      SESSION_SECRET_BASE64: key.toString('base64url'), VAULT_KEK_BASE64: key.toString('base64url'),
      VAULT_KEK_VERSION: '1', HYPERDRIVE: new Hyperdrive(), MB_DB: new Hyperdrive(),
      REQUEST_FULFILMENT_OWNER_ID: 'album-owner', REQUEST_FULFILMENT_INGEST_BEARER: bearer,
      REQUEST_FULFILMENT_SOURCE_AUDIO: '1',
      NATIVE_REST_PEPPER_BASE64: pepper.toString('base64url'), NATIVE_REST_PEPPER_VERSION: '1',
      PROGRAMMATIC_INGEST_POLICY: JSON.stringify({ environment: id(31), library: id(32), configuration: id(33),
        root_version: id(34), credentials: [{ id: 'album-credential', hmac_sha256: keyHmac }] }),
      PROGRAMMATIC_INGEST_MEDIA_ROOT: '3b'.repeat(32), PROGRAMMATIC_INGEST_DATABASE_OID: oid,
      PROGRAMMATIC_INGEST_S3_BUCKET: bucket, PROGRAMMATIC_INGEST_S3_ORIGIN: storage,
      PROGRAMMATIC_INGEST_S3_REGION: 'auto', PROGRAMMATIC_INGEST_S3_ACCESS_KEY_ID: 'ALBUMFIXTURE',
      PROGRAMMATIC_INGEST_S3_SECRET_ACCESS_KEY: 'album-fixture-secret',
    };
    const session = (session_id, user_id, created_at = now) => {
      const payload = Buffer.from(JSON.stringify({
        session_id, user_id, created_at, issued_at: created_at, expires_at: now + 900, rotation_counter: 0,
      })).toString('base64url');
      return `__Host-nntune-session=${payload}.${createHmac('sha256', key).update(payload).digest('base64url')}`;
    };
    const owner = session('owner-fresh', 'album-owner');
    const call = async (method, action, headers, body) => {
      const response = await dispatch(new Request(`${origin}/v1/admin/albums/${release}/${action}`, {
        method, headers: { origin, ...headers }, body, duplex: 'half',
      }), env);
      return { status: response.status, headers: response.headers, body: await response.json() };
    };
    const put = (file, headers = { cookie: owner }, length = file.length) =>
      call('PUT', 'tracks/1/1', { ...headers, ...(length !== undefined && { 'content-length': String(length) }) }, file);

    await t.test('a caller who is not the freshly signed-in owner is refused with the body unread', async () => {
      for (const [label, headers, status] of [
        ['signed out', {}, 404],
        ['member', { cookie: session('member-fresh', 'album-member') }, 404],
        ['another admin', { cookie: session('admin-fresh', 'album-admin') }, 404],
        ['stale owner session', { cookie: session('owner-stale', 'album-owner', now - 601) }, 401],
        ['another origin', { cookie: owner, origin: 'https://other.example.test' }, 404],
        ['bearer credential', { cookie: owner, authorization: `Bearer ${bearer}` }, 404],
      ]) {
        let read = 0;
        const body = new ReadableStream({
          pull(controller) {
            read += 1;
            controller.enqueue(tones[0]);
            controller.close();
          },
        }, { highWaterMark: 0 });
        const refused = await put(body, headers);
        assert.deepEqual([label, refused.status, read], [label, status, 0]);
        assert.match(refused.body.request_id, /^[0-9a-f]{16}$/, label);
        assert.equal(refused.headers.get('access-control-allow-origin'), headers.origin ? null : origin, label);
      }
    });

    await t.test("an owner's upload declared over the track cap is refused with the body unread", async () => {
      let read = 0;
      const body = new ReadableStream({ pull() { read += 1; } }, { highWaterMark: 0 });
      const refused = await put(body, { cookie: owner }, 64 * 1024 * 1024 + 1);
      assert.deepEqual([refused.status, refused.body.code, read], [400, 'invalid_request', 0]);
    });

    // The owner's own body. Imports stay paused here, so a body read whole reaches the route and is refused there
    // (409 imports_paused); a body the Worker will not finish reading is answered 400 before the route sees it.
    const MiB = 1024 * 1024;
    const reaches = (answer) => [answer.status, answer.body.reason];
    /** A body of `chunks`, then `end`: 'close', 'error', or 'stall' (never another byte until `release()`). */
    const body = (chunks, end = 'close') => {
      const seen = { pulls: 0, bytes: 0 };
      let release;
      const stalled = new Promise((resolve) => { release = resolve; });
      const stream = new ReadableStream({
        async pull(controller) {
          const next = chunks[seen.pulls];
          seen.pulls += 1;
          if (next) {
            seen.bytes += next.length;
            return controller.enqueue(next);
          }
          if (end === 'close') return controller.close();
          if (end === 'stall') await stalled;
          controller.error(new Error('connection lost'));
        },
      }, { highWaterMark: 0 });
      return { stream, seen, release };
    };
    const within = (ms, promise) => Promise.race([promise, new Promise((resolve) => setTimeout(() => resolve('pending'), ms))]);

    await t.test("a finite owner upload is read whole and reaches the album route", { timeout: 10_000 }, async () => {
      const { stream, seen } = body([tones[0].subarray(0, 1000), tones[0].subarray(1000)]);
      const answer = await put(stream, { cookie: owner }, tones[0].length);
      assert.deepEqual([...reaches(answer), seen.bytes], [409, 'imports_paused', tones[0].length]);
    });

    await t.test('an owner upload with no body reaches the route empty', { timeout: 10_000 }, async () => {
      const answer = await put(undefined, { cookie: owner }, 0);
      assert.deepEqual(reaches(answer), [409, 'imports_paused']);
    });

    await t.test('a malformed declared length is ignored and the body is still capped', { timeout: 10_000 }, async () => {
      for (const length of ['ten', '-1', '1e3']) {
        const { stream, seen } = body([tones[0]]);
        const answer = await put(stream, { cookie: owner }, length);
        assert.deepEqual([length, ...reaches(answer), seen.bytes], [length, 409, 'imports_paused', tones[0].length]);
      }
    });

    await t.test('an undeclared owner upload over the track cap stops being read at the cap', { timeout: 60_000 }, async () => {
      const chunk = Buffer.alloc(MiB, 1);
      const { stream, seen } = body(Array.from({ length: 80 }, () => chunk));
      const answer = await put(stream, { cookie: owner }, undefined);
      assert.deepEqual([answer.status, answer.body.code], [400, 'invalid_request']);
      // The 65th MiB crosses the cap; nothing after it is pulled.
      assert.ok(seen.pulls <= 66 && seen.bytes <= 65 * MiB, `read ${seen.pulls} chunks, ${seen.bytes} bytes`);
    });

    await t.test('an interrupted owner upload is refused, not judged', { timeout: 10_000 }, async () => {
      for (const end of ['close', 'error']) {
        const { stream, seen } = body([tones[0].subarray(0, 1000)], end);
        const answer = await put(stream, { cookie: owner }, tones[0].length);
        assert.deepEqual([end, answer.status, answer.body.code, seen.bytes], [end, 400, 'invalid_request', 1000]);
      }
    });

    await t.test('a stalled owner upload holds no answer and is refused when the connection drops', { timeout: 10_000 }, async () => {
      const { stream, seen, release } = body([tones[0].subarray(0, 1000)], 'stall');
      const pending = put(stream, { cookie: owner }, tones[0].length);
      // The Worker sets no idle limit of its own: it waits for the rest while the client and the runtime keep the
      // connection open, without reading past what was sent.
      assert.equal(await within(2_000, pending), 'pending');
      assert.equal(seen.bytes, 1000);
      release();
      const answer = await pending;
      assert.deepEqual([answer.status, answer.body.code], [400, 'invalid_request']);
    });
  });
};
