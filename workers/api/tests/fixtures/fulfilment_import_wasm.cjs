'use strict';

// New FLAC imports through the real handoff, fulfilment upload and 0109
// statements in the Worker runtime, against a disposable database and an
// in-memory S3. Every file and image is generated here; nothing is real.

const assert = require('node:assert/strict');
const { execFile, execFileSync } = require('node:child_process');
const { createHash, randomUUID } = require('node:crypto');
const { readFileSync, writeFileSync } = require('node:fs');
const { createConnection } = require('node:net');
const { join } = require('node:path');
const { Duplex } = require('node:stream');
const { promisify } = require('node:util');
const zlib = require('node:zlib');
const { test } = require('node:test');
const loadWorker = require('../../../ingest/tests/fixtures/worker_fixture_wasm.cjs');

assert.ok(process.env.GITHUB_ACTIONS === 'true' || process.env.FULFILMENT_IMPORT_DISPOSABLE_DB === '1',
  'runs only against a disposable database');
const port = Number(process.env.PGPORT ?? 5432);
const password = process.env.PGPASSWORD ?? 'ci-throwaway';
const database = 'nntunev2_staging';
const writer = 'fulfilment_import_fixture_writer';
// The API login the intake runs on.
const api = 'fulfilment_import_fixture_api';
const origin = 'https://fixture.test:8443';
const bucket = 'completion-fixture-staging';
const marker = 'x-amz-meta-nntune-completion';
const [admin, erased, member] = ['fulfilment-import-admin', 'fulfilment-import-erased', 'fulfilment-import-member'];
const { fulfilment_import_test: call, fulfilment_stored_flac: storedFlac } =
  loadWorker(process.env.FULFILMENT_IMPORT_WASM_JS, true);
const sha = (bytes) => createHash('sha256').update(bytes).digest();
const report = { submits: [], storage: {} };

function id(fill) {
  const raw = Buffer.alloc(16, fill);
  raw[6] = 0x40;
  raw[8] = 0x80;
  const hex = raw.toString('hex');
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join('-');
}
const scope = (library) => ({ environment: id(61 + library), library: id(71 + library) });

// ---- PostgreSQL ------------------------------------------------------------

const psqlArgs = ['-XqAtw', '-v', 'ON_ERROR_STOP=1', '-h', '127.0.0.1', '-p', String(port), '-U', 'postgres', '-d', database];
const psqlEnv = { PATH: process.env.PATH, PGPASSWORD: password };
const sql = async (text) => (await promisify(execFile)('psql', [...psqlArgs, '-c', text], { env: psqlEnv })).stdout.trim();
const sqlSync = (input, extra = []) => execFileSync('psql', [...psqlArgs, ...extra], { env: psqlEnv, input }).toString().trim();
const refused = async (text) => {
  try { await sql(text); } catch (error) { return error.stderr.trim(); }
  assert.fail(`accepted: ${text}`);
};

function seed() {
  const grants = ['writer', 'caller', 'reuse'].map((kind) =>
    readFileSync(join(__dirname, `ingest_session_${kind}_grants.sql`), 'utf8')
      .replaceAll('upload_fixture_writer', writer)).join('\n');
  // CI installs these before this file runs; a local disposable database has none.
  const missing = (table, ...files) => sqlSync(`SELECT to_regclass('${table}') IS NULL`) === 't'
    ? files.map((file) => readFileSync(join(__dirname, file), 'utf8')).join('\n') : '';
  const schemas = missing('public.ingest_session_part_checksums',
    '../../src/ingest_session_part_schema.sql', '../../src/ingest_session_completion_schema.sql')
    + missing('public.catalogue_s3_sources', 'storage_s3_locator_schema.sql',
      '../../../ingest/tests/fixtures/catalogue_source_schema.sql')
    + missing('public.request_fulfilment_references', 'fulfilment_import_pending_views.sql');
  const namespaces = [1, 2, 3].map((n) => `
    INSERT INTO public.storage_environments VALUES ('${scope(n).environment}');
    INSERT INTO public.storage_library_namespaces VALUES ('${scope(n).library}', '${scope(n).environment}', NULL);`);
  sqlSync(`BEGIN;
    CREATE ROLE ${writer} LOGIN NOINHERIT PASSWORD '${password}';
    CREATE ROLE ${api} LOGIN NOINHERIT PASSWORD '${password}';
    ${grants}
    ${schemas}
    GRANT SELECT (envelope_bytes), INSERT ON public.storage_object_intents TO ${writer};
    GRANT INSERT ON public.storage_object_envelope_intents TO ${writer};
    GRANT SELECT, INSERT ON public.storage_plaintext_digest_claim_intents TO ${writer};
    GRANT SELECT, INSERT ON public.ingest_session_part_checksums TO ${writer};
    GRANT SELECT, INSERT, UPDATE (validation_started, verification_state) ON public.ingest_session_completion_claims TO ${writer};
    GRANT SELECT, INSERT, UPDATE (object_id, generation, expires_at) ON public.storage_digest_reservations TO ${writer};
    GRANT INSERT ON public.storage_digest_map_intents, public.storage_digest_map_page_intents TO ${writer};
    GRANT EXECUTE ON FUNCTION public.store_storage_digest_candidate(uuid, uuid, uuid, uuid, bigint, bytea[]) TO ${writer};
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
    -- The pending storage interface: the writer reads new imports only through
    -- the shared catalogue's two views, and calls four entry points.
    GRANT SELECT ON public.request_fulfilment_references, public.request_fulfilment_decoded TO ${writer};
    GRANT EXECUTE ON FUNCTION
      public.flac_import_record(TEXT, UUID, UUID, UUID, TEXT, UUID, INTEGER, INTEGER, UUID, BYTEA, BIGINT,
        JSONB, JSONB, BYTEA, TEXT, BYTEA, BIGINT, BYTEA, INTEGER, SMALLINT, SMALLINT, INTEGER, BIGINT, TEXT, BYTEA),
      public.flac_import_publish(TEXT, UUID, UUID, TIMESTAMPTZ),
      public.flac_import_record_picture(TEXT, UUID, SMALLINT, BYTEA, BIGINT),
      public.flac_import_link_artwork(TEXT, UUID, SMALLINT, TIMESTAMPTZ) TO ${writer};
    -- What 0109 grants the API runtime, which the intake runs on.
    GRANT SELECT ON public.flac_imports, public.flac_import_pictures, public.flac_import_uploads,
      public.flac_decoded_objects, public.flac_import_tracks, public.flac_release_artwork TO ${api};
    GRANT EXECUTE ON FUNCTION
      public.flac_import_record(TEXT, UUID, UUID, UUID, TEXT, UUID, INTEGER, INTEGER, UUID, BYTEA, BIGINT,
        JSONB, JSONB, BYTEA, TEXT, BYTEA, BIGINT, BYTEA, INTEGER, SMALLINT, SMALLINT, INTEGER, BIGINT, TEXT, BYTEA),
      public.flac_import_publish(TEXT, UUID, UUID, TIMESTAMPTZ),
      public.flac_import_record_picture(TEXT, UUID, SMALLINT, BYTEA, BIGINT),
      public.flac_import_link_artwork(TEXT, UUID, SMALLINT, TIMESTAMPTZ),
      public.flac_import_unlink(TEXT, UUID, UUID, UUID) TO ${api};
    INSERT INTO public.users (id, email, created_at, role) VALUES
      ('${admin}', 'import-admin@example.invalid', 1, 'admin'),
      ('${erased}', 'import-erased@example.invalid', 1, 'admin'),
      ('${member}', 'import-member@example.invalid', 1, 'member');
    ${namespaces.join('\n')}
    COMMIT;`);
  return sqlSync(`SELECT oid FROM pg_catalog.pg_database WHERE datname = '${database}'`);
}

// An image object completed by an upload session, as the picture upload would
// leave it. The FLAC-only readback refuses images, so this stands in for it.
async function storeImage(library, image) {
  const { environment, library: lib } = scope(library);
  const [obj, gen, map, session] = [randomUUID(), randomUUID(), randomUUID(), randomUUID()];
  const job = `cover-${session}`;
  const bytes = image.length;
  const envelope = 48 + bytes + 16 * Math.ceil(bytes / 65536);
  await sql(`BEGIN;
    INSERT INTO public.storage_object_intents
    VALUES ('${obj}', '${gen}', '${environment}', '${lib}', '${id(51)}', ${bytes}, ${envelope}, decode(repeat('ab', 48), 'hex'));
    INSERT INTO public.storage_plaintext_digest_claim_intents VALUES ('${obj}', '${environment}', '${lib}', ${bytes}, '\\x${sha(image).toString('hex')}');
    INSERT INTO public.storage_digest_map_intents (map_id, object_id, environment_id, library_id, plaintext_bytes)
    VALUES ('${map}', '${obj}', '${environment}', '${lib}', ${bytes});
    INSERT INTO public.storage_digest_map_page_intents (map_id, chunk_count, page_index, expected_hash)
    SELECT '${map}', chunk_count, 0, decode(repeat('cd', 32), 'hex') FROM public.storage_digest_map_intents WHERE map_id = '${map}';
    INSERT INTO public.storage_digest_inventory_intents VALUES ('${map}', 'image-${obj}', ARRAY['page-${obj}']);
    INSERT INTO public.storage_object_envelope_intents
    VALUES ('${obj}', '${id(52)}', decode('4e4e544d454430310002', 'hex') || uuid_send('${id(52)}') || uuid_send('${environment}')
            || uuid_send('${lib}') || uuid_send('${obj}') || uuid_send('${gen}') || uuid_send('${id(51)}') || int8send(${bytes})
            || int8send(${envelope}) || decode(repeat('ab', 48), 'hex') || decode(repeat('00', 60), 'hex'));
    INSERT INTO public.storage_validated_digest_winners
      (object_id, environment_id, library_id, plaintext_bytes, plaintext_sha256, root_version_id, retain_until)
    VALUES ('${obj}', '${environment}', '${lib}', ${bytes}, '\\x${sha(image).toString('hex')}', '${id(52)}', 'infinity');
    INSERT INTO public.ingest_session_reservations (id, library_id, principal_id, idempotency_key, fingerprint,
      absolute_deadline, idle_deadline, terminal_reason, terminal_at, completed_map_id, multipart_object_id, multipart_bucket)
    VALUES ('${session}', '${lib}', '${admin}', '${job}', sha256('${job}'::bytea), now(), now(),
      'completed', now(), '${map}', '${obj}', '${bucket}');
    COMMIT;`);
  return obj;
}

class Hyperdrive {
  database = database;
  password = password;
  sockets = [];

  constructor(user = writer) {
    this.user = user;
  }

  connect() {
    const socket = createConnection({ host: '127.0.0.1', port });
    this.sockets.push(socket);
    socket.setTimeout(60_000, () => socket.destroy(new Error('fixture PostgreSQL socket timed out')));
    return { ...Duplex.toWeb(socket), opened: Promise.resolve({}), close: async () => socket.destroy() };
  }
}

// ---- S3 ----------------------------------------------------------------------

function s3() {
  const objects = new Map();
  const uploads = new Map();
  const hooks = [];
  const calls = [];
  let versions = 0;
  const state = { stopped: false, calls, objects, uploads, errors: [] };
  const run = async (event, detail) => {
    const index = hooks.findIndex((hook) => hook.event === event && hook.when(detail));
    if (index >= 0) await hooks.splice(index, 1)[0].run(detail);
  };
  state.on = (event, run, when = () => true) => hooks.push({ event, run, when });
  state.fetch = async (request) => {
    assert.ok(!state.stopped, 'no upload runs while uploads are stopped');
    const url = new URL(request.url);
    assert.equal(url.origin, origin);
    assert.ok(url.pathname.startsWith(`/${bucket}/`));
    const key = decodeURIComponent(url.pathname.slice(bucket.length + 2));
    const query = url.searchParams;
    const method = request.method;
    calls.push([method, key, url.search]);
    try {
      if (method === 'POST' && query.has('uploads')) {
        const uploadId = `u-${randomUUID()}`;
        uploads.set(uploadId, { key, marker: request.headers.get(marker), parts: new Map() });
        await run('initiate', { key, uploadId });
        return new Response(`<InitiateMultipartUploadResult><Bucket>${bucket}</Bucket><Key>${key}</Key><UploadId>${uploadId}</UploadId></InitiateMultipartUploadResult>`);
      }
      if (method === 'PUT' && query.has('partNumber')) {
        const upload = uploads.get(query.get('uploadId'));
        const number = Number(query.get('partNumber'));
        await run('part', { key, number, upload });
        const bytes = Buffer.from(await request.arrayBuffer());
        upload.parts.set(number, bytes);
        return new Response(null, { headers: { etag: `"part-${number}"`, 'x-amz-checksum-sha256': sha(bytes).toString('base64') } });
      }
      if (method === 'GET' && query.has('part-number-marker')) {
        const upload = uploads.get(query.get('uploadId'));
        const after = Number(query.get('part-number-marker'));
        const all = [...upload.parts.keys()].sort((a, b) => a - b).filter((n) => n > after);
        const page = all.slice(0, Number(query.get('max-parts')));
        const more = all.length > page.length;
        return new Response(`<ListPartsResult><Bucket>${bucket}</Bucket><Key>${key}</Key><UploadId>${query.get('uploadId')}</UploadId>`
          + `<PartNumberMarker>${after}</PartNumberMarker>${more ? `<NextPartNumberMarker>${page.at(-1)}</NextPartNumberMarker>` : ''}`
          + `<IsTruncated>${more}</IsTruncated>${page.map((n) => `<Part><PartNumber>${n}</PartNumber><ETag>&quot;part-${n}&quot;</ETag>`
            + `<Size>${upload.parts.get(n).length}</Size><ChecksumSHA256>${sha(upload.parts.get(n)).toString('base64')}</ChecksumSHA256></Part>`).join('')}`
          + '</ListPartsResult>');
      }
      if (method === 'POST' && query.has('uploadId')) {
        const upload = uploads.get(query.get('uploadId'));
        await run('complete', { key, upload });
        const numbers = [...upload.parts.keys()].sort((a, b) => a - b);
        const parts = numbers.map((n) => upload.parts.get(n));
        const composite = `${sha(Buffer.concat(parts.map(sha))).toString('base64')}-${parts.length}`;
        const version = `v-${++versions}`;
        objects.set(key, { bytes: Buffer.concat(parts), version, composite, marker: upload.marker, parts: parts.length });
        return new Response(`<CompleteMultipartUploadResult><Bucket>${bucket}</Bucket><Key>${key}</Key><ChecksumSHA256>${composite}</ChecksumSHA256></CompleteMultipartUploadResult>`,
          { headers: { 'x-amz-version-id': version } });
      }
      if (method === 'DELETE' && query.has('uploadId')) {
        uploads.delete(query.get('uploadId'));
        return new Response(null, { status: 204 });
      }
      if (method === 'PUT') {
        if (objects.has(key) && request.headers.get('if-none-match') === '*') return new Response(null, { status: 412 });
        const bytes = Buffer.from(await request.arrayBuffer());
        const version = `p-${++versions}`;
        objects.set(key, { bytes, version });
        return new Response(null, { headers: { etag: '"page"', 'x-amz-version-id': version } });
      }
      const object = objects.get(key);
      if (!object) return new Response(null, { status: 404 });
      if (query.has('versionId')) assert.equal(query.get('versionId'), object.version);
      const headers = { 'content-length': String(object.bytes.length), 'x-amz-version-id': object.version };
      if (method === 'HEAD' && !query.has('versionId')) {
        return new Response(null, { headers: { ...headers, 'x-amz-checksum-sha256': object.composite,
          'x-amz-checksum-type': 'COMPOSITE', [marker]: object.marker } });
      }
      if (method === 'HEAD') return new Response(null, { headers });
      assert.equal(method, 'GET');
      return new Response(object.bytes, { headers });
    } catch (error) {
      if (error.code === 'ERR_ASSERTION') throw error;
      if (!error.planned) state.errors.push(error.stderr ?? error.message);
      return new Response(`<Error><Code>InternalError</Code><Message>${error.message}</Message></Error>`, { status: 500 });
    }
  };
  return state;
}

// ---- Generated audio and images -----------------------------------------------

const crcTable16 = Array.from({ length: 256 }, (_, n) => {
  let c = n << 8;
  for (let i = 0; i < 8; i++) c = c & 0x8000 ? ((c << 1) ^ 0x8005) & 0xffff : (c << 1) & 0xffff;
  return c;
});
const crc16 = (bytes) => bytes.reduce((c, b) => ((c << 8) & 0xffff) ^ crcTable16[(c >> 8) ^ b], 0);
const crc8 = (bytes) => bytes.reduce((c, b) => {
  c ^= b;
  for (let i = 0; i < 8; i++) c = c & 0x80 ? ((c << 1) ^ 0x07) & 0xff : (c << 1) & 0xff;
  return c;
}, 0);
const be32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32BE(n); return b; };
const le32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
const frameNumber = (n) => n < 0x80 ? [n]
  : n < 0x800 ? [0xc0 | (n >> 6), 0x80 | (n & 0x3f)]
    : [0xe0 | (n >> 12), 0x80 | ((n >> 6) & 0x3f), 0x80 | (n & 0x3f)];

function samples({ seconds, rate = 44100, channels = 2, wave = 440, seed = 0 }) {
  const frames = Math.round(seconds * rate);
  const out = new Int32Array(frames * channels);
  let x = seed || 1;
  for (let i = 0; i < frames; i++) {
    for (let c = 0; c < channels; c++) {
      if (seed) {
        x ^= x << 13; x ^= x >>> 17; x ^= x << 5;
        out[i * channels + c] = (x >>> 16) - 32768;
      } else {
        out[i * channels + c] = Math.round(12000 * Math.sin((2 * Math.PI * wave * (c + 1) * i) / rate));
      }
    }
  }
  return { pcm: out, rate, channels };
}

// A verbatim-coded FLAC whose STREAMINFO carries the MD5 of its samples.
function flac({ pcm, rate, channels }, { bits = 16, block = 4096, tags = [], pictures = [], padding = 64 } = {}) {
  const frames = pcm.length / channels;
  const width = bits / 8;
  const raw = Buffer.alloc(pcm.length * width);
  pcm.forEach((v, i) => raw.writeIntLE(v, i * width, width));
  const info = Buffer.alloc(34);
  info.writeUInt16BE(block, 0);
  info.writeUInt16BE(block, 2);
  info.writeBigUInt64BE((BigInt(rate) << 44n) | (BigInt(channels - 1) << 41n) | (BigInt(bits - 1) << 36n) | BigInt(frames), 10);
  createHash('md5').update(raw).digest().copy(info, 18);
  const vendor = Buffer.from('nntune fixture');
  const blocks = [[0, info]];
  if (tags.length) {
    blocks.push([4, Buffer.concat([le32(vendor.length), vendor, le32(tags.length),
      ...tags.flatMap((tag) => [le32(Buffer.byteLength(tag)), Buffer.from(tag)])])]);
  }
  for (const [type, image] of pictures) {
    const mime = Buffer.from('image/png');
    blocks.push([6, Buffer.concat([be32(type), be32(mime.length), mime, be32(0), be32(32), be32(32), be32(24), be32(0),
      be32(image.length), image])]);
  }
  if (padding) blocks.push([1, Buffer.alloc(padding)]);
  const parts = [Buffer.from('fLaC')];
  blocks.forEach(([type, body], i) => {
    const head = Buffer.alloc(4);
    head[0] = (i === blocks.length - 1 ? 0x80 : 0) | type;
    head.writeUIntBE(body.length, 1, 3);
    parts.push(head, body);
  });
  const rateCode = { 8000: 4, 44100: 9, 48000: 10 }[rate];
  assert.ok(rateCode, `unsupported fixture rate ${rate}`);
  for (let f = 0, start = 0; start < frames; f++, start += block) {
    const n = Math.min(block, frames - start);
    const head = [0xff, 0xf8, 0x70 | rateCode, ((channels - 1) << 4) | ((bits === 24 ? 6 : 4) << 1),
      ...frameNumber(f), (n - 1) >> 8, (n - 1) & 0xff];
    head.push(crc8(head));
    const body = Buffer.alloc(channels * (1 + n * width));
    let o = 0;
    for (let c = 0; c < channels; c++) {
      body[o++] = 0x02;
      for (let i = 0; i < n; i++, o += width) body.writeIntBE(pcm[(start + i) * channels + c], o, width);
    }
    const frame = Buffer.concat([Buffer.from(head), body]);
    const crc = Buffer.alloc(2);
    crc.writeUInt16BE(crc16(frame));
    parts.push(frame, crc);
  }
  return Buffer.concat(parts);
}

// A seek range starts on a whole frame at or before the millisecond and holds
// the whole frame that sample is in.
function seeked(storedFile, decoded, seeks, rate) {
  storedFile.ranges.forEach(([start, end], i) => {
    const sample = Math.floor((seeks[i] * rate) / 1000);
    const first = decoded.find((f) => f.at === start);
    const holding = decoded.find((f) => f.number === Math.floor(sample / 4096));
    assert.ok(first && first.number * 4096 <= sample, `seek ${seeks[i]} starts at or before its sample`);
    assert.ok(holding.at >= start && holding.end <= end && end <= storedFile.bytes.length,
      `seek ${seeks[i]} holds its frame`);
  });
}

// Reads back what `flac()` writes: every frame's bounds, number and samples.
function frames(bytes, { channels, bits = 16 }) {
  let at = 4;
  for (let last = false; !last; at += 4 + bytes.readUIntBE(at + 1, 3)) last = (bytes[at] & 0x80) !== 0;
  const width = bits / 8;
  const out = [];
  while (at < bytes.length) {
    assert.equal(bytes.readUInt16BE(at), 0xfff8, `frame sync at ${at}`);
    const lead = bytes[at + 4];
    const numberBytes = lead < 0x80 ? 1 : lead < 0xe0 ? 2 : 3;
    const number = numberBytes === 1 ? lead : numberBytes === 2
      ? ((lead & 0x1f) << 6) | (bytes[at + 5] & 0x3f)
      : ((lead & 0x0f) << 12) | ((bytes[at + 5] & 0x3f) << 6) | (bytes[at + 6] & 0x3f);
    const head = 4 + numberBytes + 2;
    const n = bytes.readUInt16BE(at + 4 + numberBytes) + 1;
    const end = at + head + 1 + channels * (1 + n * width);
    assert.equal(crc16(bytes.subarray(at, end)), bytes.readUInt16BE(end), `frame CRC at ${at}`);
    const pcm = new Int32Array(n * channels);
    let o = at + head + 1;
    for (let c = 0; c < channels; c++, o++) {
      for (let i = 0; i < n; i++) pcm[i * channels + c] = bytes.readIntBE(o + 1 + i * width, width);
      o += n * width;
    }
    out.push({ at, end: end + 2, number, pcm });
    at = end + 2;
  }
  return out;
}

function png([r, g, b]) {
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    return Buffer.concat([be32(data.length), body, be32(zlib.crc32(body))]);
  };
  const rows = Buffer.alloc(32 * (1 + 32 * 3));
  for (let y = 0; y < 32; y++) {
    for (let x = 0; x < 32; x++) rows.set([r, g ^ x, b ^ y], y * 97 + 1 + x * 3);
  }
  const header = Buffer.concat([be32(32), be32(32), Buffer.from([8, 2, 0, 0, 0])]);
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', header), chunk('IDAT', zlib.deflateSync(rows)), chunk('IEND', Buffer.alloc(0))]);
}

// ---- The run ---------------------------------------------------------------

test('new FLAC imports store exact audio once and publish each release on its own', { timeout: 900_000 }, async (t) => {
  const oid = seed();
  const storage = s3();
  const hyperdrives = [];
  t.mock.method(globalThis, 'fetch', storage.fetch);
  t.after(() => hyperdrives.flatMap((h) => h.sockets).forEach((socket) => socket.destroy()));
  const run = async (op, fields, bodies = []) => {
    const [hyperdrive, app, apiLogin] = [new Hyperdrive(), new Hyperdrive('postgres'), new Hyperdrive(api)];
    hyperdrives.push(hyperdrive, app, apiLogin);
    const env = { COMPLETION_FIXTURE_DB: hyperdrive, FULFILMENT_FIXTURE_APP: app, FULFILMENT_FIXTURE_API: apiLogin,
      PRIVATE_TRIAL_DATABASE_OID: oid };
    const started = performance.now();
    const out = JSON.parse(await call(env, JSON.stringify({ op, library: 1, owner: admin, ...fields }), bodies));
    out.wall_ms = Math.round(performance.now() - started);
    return out;
  };
  const artist = randomUUID();
  const quote = (v) => `'${String(v).replaceAll("'", "''")}'`;
  // MusicBrainz's listing of a release: [disc, track, recording, title, length ms or null, code or null].
  const mb = (r, tracks) => sql(`BEGIN;
    INSERT INTO public.mb_artist (mbid, name) VALUES ('${artist}', 'Fixture') ON CONFLICT DO NOTHING;
    INSERT INTO public.mb_release_group (mbid, name, artist_mbid, type)
      VALUES ('${r.release}', ${quote(r.name)}, '${artist}', 'Album') ON CONFLICT DO NOTHING;
    INSERT INTO public.mb_release (mbid, artist_mbid, title, release_group_mbid, year)
      VALUES ('${r.release}', '${artist}', ${quote(r.name)}, '${r.release}', 2026) ON CONFLICT DO NOTHING;
    ${tracks.map(([disc, no, recording, title, ms, code]) => `
      INSERT INTO public.mb_recording (mbid, release_mbid, title, duration_ms)
        VALUES ('${recording}', '${r.release}', ${quote(title)}, ${ms ?? 'NULL'}) ON CONFLICT DO NOTHING;
      INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
        VALUES ('${r.release}', '${recording}', ${disc}, ${no}) ON CONFLICT DO NOTHING;
      ${code ? `INSERT INTO public.mb_recording_isrc (recording_mbid, isrc) VALUES ('${recording}', '${code}') ON CONFLICT DO NOTHING;` : ''}`).join('')}
    COMMIT;`);
  const release = (name, title = name) => ({ name, title, release: randomUUID(), recording: randomUUID() });
  const tags = (r, disc = 1, track = 1) => ({ release: r.release, recording: r.recording, disc, track,
    title: r.title, artist: 'Fixture', album: r.name });
  // One original in the private plan the cron's intake reads: the edition
  // position it was generated for, pinned to its bytes, served as body `n`.
  const master = (r, body, { disc = 1, track = 1, recording = r.recording, n = 0, ...rest } = {}) => ({
    release: r.release, disc, track, recording, bytes: body.length, sha256: sha(body).toString('hex'),
    url: `https://masters.fixture.test/${n}`, licence: 'generated', source: 'sine tones this harness generates',
    ...rest });
  const intake = async (label, masters, bodies, fields = {}) => {
    const plan = typeof masters === 'string' ? masters : JSON.stringify(masters);
    const out = await run('reference', { fingerprint: true, plan, ...fields, owner: admin }, bodies);
    report.references = [...(report.references ?? []), { label, ...out }];
    return out;
  };
  const original = async (r, body, { tags: at, ...fields } = {}) => {
    const position = at ? { disc: at.disc, track: at.track, recording: at.recording } : {};
    return (await intake(r.name, [master(r, body, position)], [body], fields)).references[0];
  };
  const submit = async (r, bodies, { approve, ...fields } = {}) => {
    if (approve !== undefined) {
      await mb(r, [[1, 1, r.recording, r.title, null, null]]);
      const recorded = await original(r, bodies[approve], { library: fields.library ?? 1 });
      assert.ok('Ok' in recorded, JSON.stringify(recorded));
    }
    const out = await run('submit', { request: `rq-${r.name}-${randomUUID()}`, tags: tags(r), fingerprint: true, ...fields }, bodies);
    report.submits.push({ release: r.name, bytes: bodies[0].length, ...out });
    return out;
  };
  const track = async (r) => sql(`SELECT id FROM public.tracks WHERE release_id = '${r.release}' AND (medium_no, track_no) = (1, 1)`);
  const reference = async (r, library = 1) => sql(`SELECT r.object_id FROM public.storage_validated_digest_references r
    JOIN public.tracks t ON t.id = r.reference_id WHERE t.release_id = '${r.release}'
      AND r.library_id = '${scope(library).library}'`);
  const imports = async (r) => Number(await sql(`SELECT count(*) FROM public.flac_imports
    WHERE release_id = '${r.release}' AND NOT metadata ? 'reference'`));
  // The object a submit's staged import keeps, by its own reference: the
  // import's id marked UUID version 8. Empty once it is not staged.
  const staging = async (out) => sql(`SELECT object_id FROM public.storage_validated_digest_references
    WHERE reference_id = overlay('${out.stored.import}'::uuid::text PLACING '8' FROM 15 FOR 1)::uuid`);
  const entry = (out) => ({ ticket: out.ticket, disc: 1, track: 1, import: out.staged.import, covers: out.staged.covers });
  const publish = (r, outs) => run('release', { tags: tags(r), entries: outs.map(entry) });
  const playSql = readFileSync(join(__dirname, '../../src/private_catalogue_read.sql'), 'utf8');
  const playable = async (r, library = 1) => {
    const trackId = await track(r);
    if (!trackId) return '';
    return sql(`PREPARE play(text, text, text, bigint, text, text, text, text) AS ${playSql};
      EXECUTE play('${trackId}', '${scope(library).environment}', '${scope(library).library}', NULL, '${id(51)}', '${bucket}', NULL, NULL)`);
  };
  const artwork = async (r) => sql(`SELECT w.plaintext_sha256 FROM public.flac_release_artwork a
    JOIN public.storage_validated_digest_references r USING (environment_id, library_id, reference_id)
    JOIN public.storage_validated_digest_winners w ON w.object_id = r.object_id
    WHERE a.release_id = '${r.release}' AND a.picture_type = 3`);

  const covers = { one: png([200, 30, 30]), two: png([30, 30, 200]), late: png([30, 200, 30]), real: png([90, 90, 90]) };
  const tone = samples({ seconds: 3 });
  const changed = { ...tone, pcm: Int32Array.from(tone.pcm) };
  changed.pcm[44100 * 2 + 1] += 1;
  const files = {
    a: flac(tone, { tags: ['TITLE=Tone A', 'ALBUM=Release A'], pictures: [[3, covers.one]], padding: 512 }),
    retagged: flac(tone, { tags: ['TITLE=Tone A', 'ALBUM=Other', 'COMMENT=retagged'], pictures: [[3, covers.late]], padding: 9 }),
    recompressed: flac(tone, { block: 1152, tags: ['TITLE=Tone A', 'ALBUM=Release B'], pictures: [[3, covers.two]] }),
    changed: flac(changed, { tags: ['TITLE=Tone A'] }),
    wide: flac(tone, { bits: 24, tags: ['TITLE=Tone A'] }),
    substituted: flac(samples({ seconds: 2, wave: 523 }), {}),
    late: flac(samples({ seconds: 2, wave: 587 }), {}),
    concurrent: flac(samples({ seconds: 2, wave: 659 }), {}),
    erased: flac(samples({ seconds: 2, wave: 698 }), {}),
    member: flac(samples({ seconds: 2, wave: 784 }), {}),
    obsolete: flac(samples({ seconds: 2, wave: 880 }), {}),
    replacement: flac(samples({ seconds: 2, wave: 932 }), {}),
    unproven: flac(samples({ seconds: 2, wave: 466 }), { tags: ['TITLE=Echo'] }),
    long: flac(samples({ seconds: 32, seed: 0x9e3779b9 }), { tags: ['TITLE=Noise'] }),
  };
  const flip = (bytes) => { const b = Buffer.from(bytes); b[b.length - 7] ^= 1; return b; };
  const stored = (bytes, seeks = []) => {
    const [plain, meta] = storedFlac(bytes, seeks.map(BigInt));
    return { bytes: Buffer.from(plain), ...JSON.parse(meta) };
  };
  const A = release('A', 'Tone A'), B = release('B', 'Tone A'), C = release('C', 'Tone A'), D = release('D', 'Tone A');
  const E = release('E', 'Tone A');
  const G = release('G'), L = release('L'), N = release('N', 'Noise'), X = release('X'), Y = release('Y'), Z = release('Z');
  const M = release('M'), F = release('F', 'Echo');
  const objectOf = {};
  const staged = {};

  await t.test('an unclear recording stays unpublished even when its bytes are good', async () => {
    const out = await submit(A, [files.a]);
    assert.match(out.placement, /^Review/);
    assert.equal(out.opened, 1);
    assert.equal(await imports(A), 0);
  });

  await t.test('a cover can link only when its import is recorded before the image upload completes', async () => {
    // A picture stored before any import records it never becomes artwork.
    await storeImage(1, covers.late);
    // B's first attempt records its cover, then its audio upload fails.
    storage.on('part', () => { throw Object.assign(new Error('provider unavailable'), { planned: true }); });
    const failed = await submit(B, [files.recompressed], { approve: 0 });
    assert.equal(failed.error?.[1], true, JSON.stringify(failed));
    assert.equal(await sql(`SELECT count(*) FROM public.catalogue_s3_sources s JOIN public.tracks t ON t.id = s.track_id
      WHERE t.release_id = '${B.release}'`), '0');
    assert.equal(await imports(B), 1);
  });

  await t.test('the first import uploads one minimal stored FLAC and stages it, out of every position', async () => {
    let pictureStored;
    storage.on('part', async () => {
      // Both covers' uploads complete after their imports recorded them.
      pictureStored = [await storeImage(1, covers.one), await storeImage(1, covers.two)];
    });
    const out = await submit(A, [files.a], { approve: 0 });
    assert.deepEqual(storage.errors, []);
    assert.equal(out.error, null, JSON.stringify(out));
    assert.equal(out.opened, 4);
    assert.equal(out.stored.uploaded, true);
    assert.deepEqual(out.stored.covers, [3]);
    objectOf.a = out.stored.object;
    staged.A = out;
    const expected = stored(files.a);
    const row = (await sql(`SELECT encode(plaintext_sha256, 'hex'), plaintext_bytes FROM public.storage_validated_digest_winners
      WHERE object_id = '${out.stored.object}'`)).split('|');
    assert.deepEqual(row, [sha(expected.bytes).toString('hex'), String(expected.bytes.length)]);
    assert.ok(expected.bytes.length < files.a.length - covers.one.length, 'tags, padding and pictures are not stored');
    // One import per job: the FLAC upload's key is the import's job, by the same principal and library.
    const job = await sql(`SELECT f.principal_id || '|' || f.library_id || '|' || (r.terminal_reason = 'completed')
                            || '|' || (p.captured_at < r.terminal_at)
      FROM public.flac_imports f JOIN public.ingest_session_reservations r
        ON (r.idempotency_key, r.principal_id, r.library_id) = (f.job_id, f.principal_id, f.library_id)
      JOIN public.flac_import_pictures p USING (import_id)
      WHERE f.import_id = '${out.stored.import}'`);
    assert.equal(job, `${admin}|${scope(1).library}|true|true`);
    assert.equal(await staging(out), out.stored.object, 'its own reference keeps the stored audio');
    assert.equal(await sql(`SELECT count(*) FROM public.catalogue_s3_sources WHERE source_job_id = '${out.ticket}'`), '0');
    assert.equal(await track(A), '', 'no position is taken until its release is published');
    assert.equal(await artwork(A), '', 'its cover links once it plays');
    assert.ok(pictureStored.length === 2);
  });

  await t.test('a late retry with a fresh import reuses the stored audio and links its own cover', async () => {
    const out = await submit(B, [files.recompressed], { approve: 0 });
    assert.equal(out.error, null, JSON.stringify(out));
    assert.equal(out.opened, 3);
    assert.equal(out.stored.uploaded, false);
    assert.equal(out.stored.object, objectOf.a, 'differently tagged, recompressed audio shares one object');
    assert.deepEqual(out.stored.covers, [3]);
    assert.equal(await imports(B), 2);
    assert.equal(await staging(out), objectOf.a);
    staged.B = out;
  });

  await t.test('a picture stored before its import was recorded does not link', async () => {
    const out = await submit(C, [files.retagged], { approve: 0 });
    assert.equal(out.error, null, JSON.stringify(out));
    assert.equal(out.stored.object, objectOf.a);
    assert.deepEqual(out.stored.covers, [3]);
    assert.equal(await artwork(C), '');
    staged.C = out;
  });

  await t.test('only a reference approves audio, and no file publishes without a proof', async () => {
    const approved = async (r) => (await run('approved', { tags: tags(r) })).approved;
    // A's original is its reference; A's proven publication adds nothing to it.
    assert.deepEqual(await approved(A), { Ok: 1 });
    const kept = `SELECT count(*) FROM public.flac_imports WHERE release_id = '${A.release}'`;
    assert.equal(await sql(`${kept} AND jsonb_typeof(metadata -> 'proof') = 'object'`), '1');
    // Even identical audio is ambiguous if a legacy original lacks the
    // recording ID or names another recording at the same position.
    for (const recording of ['NULL::text', quote(randomUUID())]) {
      const job = 'ambiguous-' + randomUUID();
      await sql(`INSERT INTO public.flac_imports
        SELECT (jsonb_populate_record(NULL::public.flac_imports, to_jsonb(i) ||
          jsonb_build_object('import_id', gen_random_uuid(), 'job_id', '${job}', 'recording_id', ${recording}))).*
        FROM public.flac_imports i WHERE release_id = '${A.release}' AND metadata ? 'reference'`);
      assert.deepEqual(await approved(A), { Ok: 0 });
      assert.deepEqual(await original(A, files.a), { Err: 'fulfilment_reference_occupied' });
      await sql(`DELETE FROM public.flac_imports WHERE job_id = '${job}'`);
    }
    // A second reference that disagrees leaves the position with none.
    const other = randomUUID();
    await sql(`INSERT INTO public.flac_imports (import_id, environment_id, library_id, principal_id, job_id,
        release_id, medium_no, track_no, recording_id, received_sha256, received_bytes, source, metadata,
        declared_md5, rejected_reason, stored_sha256, stored_bytes, decoded_sha256, sample_rate, bits_per_sample,
        channel_count, channel_mask, sample_count, fingerprint_version, fingerprint)
      SELECT '${other}', environment_id, library_id, principal_id,
        'reference-${other}', release_id, medium_no, track_no, recording_id, received_sha256, received_bytes, source,
        metadata, declared_md5, rejected_reason, stored_sha256, stored_bytes, sha256(decoded_sha256), sample_rate,
        bits_per_sample, channel_count, channel_mask, sample_count, fingerprint_version, fingerprint
      FROM public.flac_imports WHERE release_id = '${A.release}' AND metadata ? 'reference'`);
    assert.deepEqual(await approved(A), { Ok: 0 });
    // With the references gone, A's proven publication is not approved either.
    await sql(`DELETE FROM public.flac_imports WHERE release_id = '${A.release}' AND metadata ? 'reference'`);
    assert.deepEqual(await approved(A), { Ok: 0 }, 'a publication never approves itself');
    assert.deepEqual(await original(A, files.a), { Ok: true });
    assert.deepEqual(await original(A, files.a), { Ok: false }, 'the same original is already the reference');
    assert.deepEqual(await original(A, files.changed), { Err: 'fulfilment_reference_occupied' });
    assert.deepEqual(await approved(A), { Ok: 1 });
    // A file an owner placed by its tags and confirmed by listening, with no proof.
    await mb(F, [[1, 1, F.recording, F.title, null, null]]);
    const out = await submit(F, [files.unproven], { unproven: true });
    assert.deepEqual(out.error, ['fulfilment_proof_missing', false], JSON.stringify(out));
    assert.equal(await imports(F), 0);
    assert.equal(await reference(F), '', 'nothing is published');
    assert.deepEqual(await approved(F), { Ok: 0 });
  });

  await t.test('a pin that names the reference a catalogue change made obsolete replaces it and keeps it', async () => {
    const W = release('W');
    const [old, now] = [W.recording, randomUUID()];
    await mb(W, [[1, 1, old, W.title, null, null]]);
    assert.deepEqual(await original(W, files.obsolete), { Ok: true });
    await sql(`BEGIN;
      INSERT INTO public.mb_recording (mbid, release_mbid, title, duration_ms) VALUES ('${now}', '${W.release}', 'W', NULL);
      UPDATE public.mb_track SET recording_mbid = '${now}' WHERE release_mbid = '${W.release}' AND recording_mbid = '${old}';
      COMMIT;`);
    const named = { recording: old, sha256: sha(files.obsolete).toString('hex') };
    const replace = async (withdraws, fields = {}) => {
      const pin = master(W, files.replacement, { recording: now, ...(withdraws && { withdraws }) });
      return (await intake('W', [pin], [files.replacement], fields)).references[0];
    };
    const kept = () => sql(`SELECT string_agg(recording_id::text, ',' ORDER BY captured_at) FROM public.flac_imports
      WHERE release_id = '${W.release}' AND metadata ? 'reference'`);
    const counted = () => sql(`SELECT string_agg(recording_id::text, ',') FROM public.request_fulfilment_references
      WHERE release_id = '${W.release}'`);
    assert.deepEqual(await replace(null), { Err: 'fulfilment_reference_occupied' }, 'a new pin alone');
    const replacementSha = sha(files.replacement).toString('hex');
    for (const stale of [{ ...named, sha256: replacementSha }, { ...named, recording: randomUUID() }]) {
      assert.deepEqual(await replace(stale), { Err: 'fulfilment_reference_occupied' }, JSON.stringify(stale));
    }
    assert.deepEqual(await replace(named, { claimed: true }), { Err: 'fulfilment_reference_claimed' });
    assert.deepEqual([await kept(), await counted()], [old, old]);
    assert.deepEqual(await replace(named), { Ok: true });
    assert.deepEqual(await replace(named), { Ok: false }, 'a replay records nothing');
    assert.deepEqual([await kept(), await counted()], [`${old},${now}`, now], 'the obsolete reference stays recorded');
    assert.deepEqual(await original(W, files.obsolete), { Err: 'fulfilment_reference_occupied' }, 'the old pin stays out');
    assert.equal(await sql(`SELECT has_table_privilege('${api}', 'public.flac_imports', 'SELECT')
      AND NOT has_table_privilege('${api}', 'public.flac_imports', 'INSERT, UPDATE, DELETE, TRUNCATE')`), 't',
      'the API login only reads and records through the entry point');
  });

  await t.test('an image through the fulfilment upload path is refused by the FLAC-only readback', async () => {
    const before = storage.calls.length;
    const out = await run('upload', { request: randomUUID() }, [covers.real]);
    assert.deepEqual(out.uploaded, { Err: 'fulfilment_invalid_flac' },
      JSON.stringify(storage.calls.slice(before).map(([method, , search]) => `${method} ${search}`)));
  });

  await t.test('one changed sample or another format never reuses the audio', async () => {
    const refused = await submit(D, [files.changed, files.a], { approve: 1 });
    assert.match(refused.placement, /^(Review|Block)/);
    assert.equal(refused.opened, 1);
    assert.equal(await imports(D), 0);
    const changedOut = await submit(release('D2', 'Tone A'), [files.changed], { approve: 0 });
    assert.equal(changedOut.stored.uploaded, true);
    assert.notEqual(changedOut.stored.object, objectOf.a);
    const wideOut = await submit(E, [files.wide], { approve: 0 });
    assert.equal(wideOut.stored.uploaded, true);
    assert.notEqual(wideOut.stored.object, objectOf.a);
    assert.notEqual(wideOut.stored.object, changedOut.stored.object);
  });

  await t.test('a substitution on any later fetch publishes nothing', async () => {
    const bad = flip(files.substituted);
    for (const serve of [[0, 1], [0, 0, 1], [0, 0, 0, 1]]) {
      const out = await submit(G, [files.substituted, bad], { approve: 0, serve });
      assert.equal(out.error?.[1], true, JSON.stringify(out));
      assert.match(out.error[0], /^(fulfilment_download_changed|body_differs)$/);
      assert.equal(await reference(G), '');
    }
    assert.equal(await imports(G), 1, 'only the upload pass had recorded its import');
    const out = await submit(G, [files.substituted], { approve: 0 });
    assert.equal(out.stored.uploaded, true);
    assert.equal(await imports(G), 2);
  });

  await t.test('a multipart upload stores one object', async () => {
    const before = storage.objects.size;
    const out = await submit(N, [files.long], { approve: 0 });
    assert.equal(out.error, null, JSON.stringify(out));
    assert.equal(out.stored.uploaded, true);
    const media = [...storage.objects.values()].slice(before).filter((o) => o.parts);
    assert.deepEqual(media.map((o) => o.parts), [2]);
    objectOf.long = out.stored.object;
  });

  await t.test('a release refused at a taken position keeps its staged audio, and a later delivery publishes without uploading again', async () => {
    storage.on('complete', async () => {
      await sql(`INSERT INTO public.tracks (release_id, medium_no, track_no, mbid, title, duration_ms)
        VALUES ('${L.release}', 1, 1, '${randomUUID()}', 'Another recording', NULL)`);
    });
    const first = await submit(L, [files.late], { approve: 0 });
    assert.equal(first.error, null, JSON.stringify(first));
    assert.equal(first.stored.uploaded, true);
    const refused = await publish(L, [first]);
    assert.deepEqual([refused.released, refused.error], [false, 'fulfilment_proof_changed'], JSON.stringify(refused));
    assert.equal(await reference(L), '');
    assert.equal(await staging(first), first.stored.object, 'the refused release rolled back and left it staged');
    await sql(`DELETE FROM public.tracks WHERE release_id = '${L.release}'`);
    const retry = await submit(L, [files.late], { approve: 0 });
    assert.equal(retry.error, null, JSON.stringify(retry));
    assert.equal(retry.stored.uploaded, false);
    assert.equal(retry.opened, 3);
    assert.equal(await imports(L), 2);
    const released = await publish(L, [retry]);
    assert.equal(released.released, true, JSON.stringify(released));
    assert.equal(await reference(L), first.stored.object);
    assert.equal(await staging(retry), '', 'publishing replaced its staged reference');
    // Cleanup by ticket drops what the first delivery staged and nothing published.
    const tickets = [first.ticket, retry.ticket];
    assert.deepEqual((await run('unstage', { tickets })).unstaged, { Ok: 1 });
    assert.deepEqual((await run('unstage', { tickets })).unstaged, { Ok: 0 });
    assert.equal(await staging(first), '');
    assert.notEqual(await playable(L), '');
    assert.deepEqual((await publish(L, [retry])).released, true, 'a replay publishes nothing twice');
    assert.equal(await sql(`SELECT count(*) FROM public.catalogue_s3_sources s JOIN public.tracks t ON t.id = s.track_id
      WHERE t.release_id = '${L.release}'`), '1');
  });

  await t.test('concurrent duplicates store the audio once', async () => {
    let release;
    const second = new Promise((resolve) => { release = resolve; });
    storage.on('initiate', () => Promise.race([second, new Promise((resolve) => setTimeout(resolve, 2000))]));
    storage.on('initiate', () => release());
    const outs = await Promise.all([X, Y].map((r) => submit(r, [files.concurrent], { approve: 0 })));
    const done = [...outs];
    for (const [index, out] of outs.entries()) {
      if (out.error) {
        assert.equal(out.error[1], true, JSON.stringify(out));
        const retry = await submit([X, Y][index], [files.concurrent], { approve: 0 });
        assert.equal(retry.error, null, JSON.stringify(retry));
        assert.equal(retry.stored.uploaded, false);
        done[index] = retry;
      }
    }
    const objects = await Promise.all(done.map(staging));
    assert.ok(objects[0]);
    assert.equal(objects[0], objects[1]);
    report.concurrent = outs.map((o) => ({ error: o.error, uploaded: o.stored?.uploaded }));
  });

  await t.test('an account erased during an import publishes nothing', async () => {
    storage.on('part', async () => {
      await sql(`UPDATE public.users SET deleting_at = clock_timestamp() WHERE id = '${erased}'`);
    });
    const out = await submit(Z, [files.erased], { approve: 0, owner: erased });
    assert.equal(out.error?.[1], false, JSON.stringify(out));
    assert.equal(await reference(Z), '');
    assert.equal(await track(Z), '');
    report.erasure = { error: out.error, imports: await imports(Z),
      delete: await refused(`BEGIN; DELETE FROM public.users WHERE id = '${erased}'; ROLLBACK;`).catch((e) => e.message) };
  });

  await t.test('only an admin may import into the shared library, and each library keeps its own object', async () => {
    const out = await submit(M, [files.member], { approve: 0, owner: member });
    assert.equal(out.error?.[1], false, JSON.stringify(out));
    assert.equal(await imports(M), 0);
    // A track has one catalogue source, so the other library's import is its own release.
    const other = await submit(release('A2', 'Tone A'), [files.a], { approve: 0, library: 2 });
    assert.equal(other.error, null, JSON.stringify(other));
    assert.equal(other.stored.uploaded, true);
    assert.notEqual(other.stored.object, objectOf.a);
  });

  await t.test('a released release plays the exact stored samples and seeks within them', async () => {
    assert.equal(await playable(A), '', 'staged until released');
    const stagedN = report.submits.find((s) => s.release === N.name && s.staged);
    const released = {};
    for (const [r, out] of [[A, staged.A], [B, staged.B], [C, staged.C], [N, stagedN]]) released[r.name] = await publish(r, [out]);
    // Each cover links once its import plays; one stored before its import recorded it does not.
    assert.deepEqual(Object.values(released).map((o) => [o.released, o.error]), [[true, null], [true, null], [true, null], [true, null]],
      JSON.stringify(released));
    assert.deepEqual([released.A.covers, released.B.covers], [[[3, true]], [[3, true]]], JSON.stringify(released));
    assert.notDeepEqual(released.C.covers, [[3, true]], JSON.stringify(released));
    assert.equal(await artwork(A), `\\x${sha(covers.one).toString('hex')}`);
    assert.equal(await artwork(B), `\\x${sha(covers.two).toString('hex')}`);
    assert.equal(await artwork(C), '');
    // A replay links the same covers again and publishes nothing twice.
    const replay = await publish(A, [staged.A]);
    assert.deepEqual([replay.released, replay.covers], [true, [[3, true]]], JSON.stringify(replay));
    for (const out of [staged.A, staged.B, staged.C, stagedN]) assert.equal(await staging(out), '', 'published, so no longer staged');
    const seeks = [0, 1, 999, 1000, 2500, 2999];
    const a = stored(files.a, seeks);
    // Every release of this audio plays the one stored object, with its own duration.
    for (const r of [A, B, C]) {
      const row = (await playable(r)).split('|');
      assert.equal(row[1], objectOf.a, r.name);
      assert.equal(row.at(-1), sha(a.bytes).toString('hex'), r.name);
      assert.equal(row[9], String(a.duration_ms), r.name);
    }
    // The served bytes decode to exactly the received samples.
    const decoded = frames(a.bytes, tone);
    assert.deepEqual(Int32Array.from(decoded.flatMap((f) => [...f.pcm])), tone.pcm);
    seeked(a, decoded, seeks, tone.rate);
    // New tags, pictures or padding change neither the stored bytes nor a seek.
    const retagged = stored(files.retagged, seeks);
    assert.deepEqual([sha(retagged.bytes), retagged.ranges], [sha(a.bytes), a.ranges]);
    // Recompression keeps the exact audio key, which is why B plays A's object.
    const recompressed = stored(files.recompressed);
    assert.equal(recompressed.key, a.key);
    assert.notDeepEqual(sha(recompressed.bytes), sha(a.bytes));
    const longSeeks = [0, 4999, 5000, 7000, 12345, 31999];
    const long = stored(files.long, longSeeks);
    const row = (await playable(N)).split('|');
    assert.deepEqual([row[1], row.at(-1)], [objectOf.long, sha(long.bytes).toString('hex')]);
    const noise = samples({ seconds: 32, seed: 0x9e3779b9 });
    const longFrames = frames(long.bytes, noise);
    assert.deepEqual(Int32Array.from(longFrames.flatMap((f) => [...f.pcm])), noise.pcm);
    seeked(long, longFrames, longSeeks, noise.rate);
    assert.ok(new Set(long.ranges.map(([start]) => start)).size >= 3, 'seeks use more than one anchor');
    report.storage.stored_flac = { a: a.bytes.length, long: long.bytes.length };
    report.storage.covers = Object.fromEntries(Object.entries(covers).map(([name, image]) => [name, image.length]));
  });

  await t.test('a cover stored after its release links on the replay, and a lapsed one never links', async () => {
    const [late, lapsed] = [png([120, 60, 200]), png([60, 200, 120])];
    const [K, V] = [release('K'), release('V')];
    const body = (seed, image) => flac(samples({ seconds: 2, seed }), { pictures: [[3, image]] });
    const k = await submit(K, [body(0x2545f491, late)], { approve: 0 });
    const v = await submit(V, [body(0x6c078965, lapsed)], { approve: 0 });
    assert.deepEqual([k.error, v.error, k.stored.covers, v.stored.covers], [null, null, [3], [3]], JSON.stringify([k, v]));
    // K's image upload completes only after K's release commits, so its link waits for a replay.
    const first = await publish(K, [k]);
    assert.deepEqual([first.released, first.covers], [true, [[3, null]]], JSON.stringify(first));
    assert.notEqual(await playable(K), '');
    await storeImage(1, late);
    const replay = await publish(K, [k]);
    assert.deepEqual([replay.released, replay.covers], [true, [[3, true]]], JSON.stringify(replay));
    assert.equal(await artwork(K), `\\x${sha(late).toString('hex')}`);
    // V's image outlives its retention unlinked, so storage admits deleting it.
    const image = await storeImage(1, lapsed);
    assert.equal(await sql(`UPDATE public.storage_validated_digest_winners SET retain_until = now() - interval '1 second'
      WHERE object_id = '${image}';
      SELECT public.admit_storage_digest_delete(w.environment_id, w.library_id, w.plaintext_sha256, w.plaintext_bytes,
        w.object_id, i.generation_id, w.root_version_id)
      FROM public.storage_validated_digest_winners w JOIN public.storage_object_intents i USING (object_id)
      WHERE w.object_id = '${image}'`), 't');
    const expired = await publish(V, [v]);
    assert.deepEqual([expired.released, expired.covers], [true, [[3, null]]], JSON.stringify(expired));
    assert.equal(await artwork(V), '');
    assert.notEqual(await playable(V), '', 'the release plays without its cover');
  });

  await t.test('removing one release keeps the shared audio playing for the others', async () => {
    const trackB = await track(B);
    const { environment, library } = scope(1);
    assert.equal(await sql(`SELECT public.flac_import_unlink('${admin}', '${environment}', '${library}', '${trackB}')`), 't');
    assert.equal(await playable(B), '');
    assert.equal((await playable(A)).split('|')[1], objectOf.a);
    assert.equal((await playable(C)).split('|')[1], objectOf.a);
    assert.equal(await sql(`SELECT deleting_at IS NULL FROM public.storage_validated_digest_winners WHERE object_id = '${objectOf.a}'`), 't');
  });

  // ---- Whole requests through the real worker ---------------------------------
  // A two-disc album whose 1-2 and 2-1 are different recordings both titled
  // "Echo", of one length. Each original comes from the generator, a channel
  // independent of the source; Sonari's files are other encodings of them.
  // The request cases decode each stereo tone many times in debug Wasm.
  // Keep their duration at 8 kHz and retain 44.1 kHz for rollout, seeks and multipart.
  const albumRate = 8000;
  let codeNo = 0;
  // A track is [disc, no, title, wave], or a track of another release whose
  // recording and audio it shares at [disc, no].
  const album = (name, specs, coded = () => false, rate = albumRate) => {
    const r = release(name);
    r.tracks = specs.map(([disc, no, title, wave], i) => typeof title === 'object'
      ? { ...title, disc, no, sent: undefined }
      : { disc, no, title, ms: 2000, recording: randomUUID(), pcm: samples({ seconds: 2, wave, rate }),
        code: coded(i) ? `XXFIX26${String(++codeNo).padStart(5, '0')}` : null });
    for (const t of r.tracks) {
      t.original ??= flac(t.pcm, { block: 1152, tags: [`TITLE=${t.title}`] });
      t.sent = flac(t.pcm, { tags: [`TITLE=${t.title}`, ...(t.code ? [`ISRC=${t.code}`] : []), `ALBUM=${name}`] });
    }
    return r;
  };
  const echo = (name, coded) => album(name, [[1, 1, 'Dawn', 523], [1, 2, 'Echo', 587], [2, 1, 'Echo', 659], [2, 2, 'Dusk', 698]], coded);
  const at = (r, disc, no) => r.tracks.find((t) => t.disc === disc && t.no === no);
  // MusicBrainz lists each position's code, except that it knows none of the
  // codes the source sends for an `unknown` release.
  const listed = async (r, kind) => mb(r, r.tracks.map((t) => [t.disc, t.no, t.recording, t.title, t.ms,
    kind === 'unknown' ? null : t.code]));
  const referenced = async (r, positions = r.tracks) => {
    for (const t of positions) {
      const out = await original({ ...r, recording: t.recording, title: t.title }, t.original,
        { tags: tags({ ...r, recording: t.recording, title: t.title }, t.disc, t.no) });
      assert.deepEqual(out, { Ok: true }, `${r.name} ${t.disc}-${t.no}`);
    }
  };
  // Tracks 1-2 and 2-1 swapped, each under the other's tags, title and code.
  const swapped = (r) => r.tracks.map((t) => {
    const other = t.title === 'Echo' ? r.tracks.find((o) => o.title === 'Echo' && o !== t) : t;
    return flac(other.pcm, { tags: [`TITLE=${t.title}`, ...(t.code ? [`ISRC=${t.code}`] : []), `ALBUM=${r.name}`] });
  });
  const ask = async (r, bodies, fields = {}) => {
    const request = fields.request ?? `rq-${r.name}`;
    await sql(`INSERT INTO public.track_requests (id, target_kind, target_mbid, title, status, created_at)
        VALUES ('${request}', 'release', '${r.release}', ${quote(r.name)}, 'open', 1) ON CONFLICT DO NOTHING;
      INSERT INTO public.track_request_supporters (request_id, user_id, requested_at)
        VALUES ('${request}', '${admin}', 1) ON CONFLICT DO NOTHING`);
    const listing = { id: `alb-${r.name}`, artist: 'Fixture', name: r.name,
      tracks: r.tracks.map((t) => ({ disc: t.disc, track: t.no, title: t.title, duration_ms: t.ms, isrc: t.code })) };
    const delivered = fields.deliver ?? r.tracks;
    const files = delivered.map((t) => ({ id: `f-${r.name}-${t.disc}-${t.no}`, disc: t.disc, track: t.no, isrc: t.code,
      body: r.tracks.indexOf(t) }));
    // The plan pins `originals`; the host serves each but those `down`.
    const hosted = fields.originals ?? [];
    const plan = fields.originals && JSON.stringify(hosted.map((t, j) => master(r, t.original,
      { disc: t.disc, track: t.no, recording: t.recording, n: fields.down?.includes(t) ? 999 : bodies.length + j })));
    const out = await run('request', { request, fingerprint: true,
      run: { release: r.release, album: listing, files, confirm: true, tamper: fields.tamper, plan,
        masters_from: fields.from ?? 0 } }, [...bodies, ...hosted.map((t) => t.original)]);
    const released = await sql(`SELECT count(*) FROM public.catalogue_s3_sources s JOIN public.tracks t ON t.id = s.track_id
      WHERE t.release_id = '${r.release}' AND s.accepted_seq >= 0`);
    const [status, notices] = (await sql(`SELECT r.status, (SELECT count(*) FROM public.track_request_notices n
      WHERE n.request_id = r.id) FROM public.track_requests r WHERE r.id = '${request}'`)).split('|');
    const result = { ...out, released: Number(released), status, notices: Number(notices) };
    report.requests = [...(report.requests ?? []), { release: r.name, ...result }];
    return result;
  };
  const playsAt = async (r, t) => {
    const trackId = await sql(`SELECT id FROM public.tracks WHERE release_id = '${r.release}'
      AND (medium_no, track_no) = (${t.disc}, ${t.no})`);
    if (!trackId) return '';
    return sql(`PREPARE play_at(text, text, text, bigint, text, text, text, text) AS ${playSql};
      EXECUTE play_at('${trackId}', '${scope(1).environment}', '${scope(1).library}', NULL, '${id(51)}', '${bucket}', NULL, NULL)`);
  };
  const codes = { all: () => true, partial: (i) => i === 0, none: () => false, unknown: () => true };
  // The same performance with a word muted at one second, as a clean edition has.
  const muted = (pcm) => {
    const out = { ...pcm, pcm: Int32Array.from(pcm.pcm) };
    out.pcm.fill(0, pcm.rate * pcm.channels, (pcm.rate + pcm.rate / 10) * pcm.channels);
    return out;
  };
  const nothing = (out, label) => {
    assert.notEqual(out.state, 'playable', `${label}: ${JSON.stringify(out)}`);
    assert.deepEqual([out.released, out.status, out.notices], [0, 'open', 0], `${label}: ${JSON.stringify(out)}`);
  };

  // Each test runs every case before asserting, so a before run reports them all.
  await t.test('swapped audio under copied codes and tags never publishes, even after the owner confirms', async () => {
    const outs = {};
    for (const [kind, coded] of Object.entries(codes)) {
      const r = echo(`swap-${kind}`, coded);
      await listed(r, kind);
      outs[kind] = await ask(r, swapped(r), { originals: r.tracks });
    }
    // A clean edition's 1-2 under the explicit edition's tags and codes.
    const r = echo('wrong-edition', codes.all);
    await listed(r);
    outs['wrong edition'] = await ask(r, r.tracks.map((t, i) => i !== 1 ? t.sent
      : flac(muted(t.pcm), { tags: [`TITLE=${t.title}`, `ISRC=${t.code}`, `ALBUM=${r.name}`] })), { originals: r.tracks });
    for (const [kind, out] of Object.entries(outs)) nothing(out, kind);
  });

  // A position held before imports were staged.
  await t.test('a file already held at its position counts only as the exact audio it holds', async () => {
    const holdAt = (r, t, body) => run('hold', { request: `${r.name}-${t.disc}-${t.no}`, fingerprint: true,
      tags: tags({ ...r, recording: t.recording, title: t.title }, t.disc, t.no) }, [body]);
    const r = echo('held-swap', codes.all);
    await listed(r);
    await referenced(r);
    const [one, two] = [at(r, 1, 2), at(r, 2, 1)];
    // The owner holds each Echo position with the other Echo's audio.
    assert.ok((await holdAt(r, one, two.sent)).held.Ok);
    assert.ok((await holdAt(r, two, one.sent)).held.Ok);
    const out = await ask(r, r.tracks.map((t) => t.sent));
    const heard = await playsAt(r, one);
    // A held file that is its position's reference completes with the rest.
    const good = echo('held-good', codes.all);
    await listed(good);
    await referenced(good);
    const mine = at(good, 1, 2);
    assert.ok((await holdAt(good, mine, mine.sent)).held.Ok);
    const done = await ask(good, good.tracks.map((t) => t.sent));
    nothing(out, 'held swap');
    assert.equal(heard, '', 'the held file stays unheard');
    assert.deepEqual([done.state, done.released, done.status, done.notices], ['playable', 4, 'fulfilled', 1], JSON.stringify(done));
  });

  await t.test('an album that repeats a title completes when every file is its reference, and plays each recording', async () => {
    const done = [];
    for (const kind of Object.keys(codes)) {
      const r = echo(`good-${kind}`, codes[kind]);
      await listed(r, kind);
      done.push([kind, r, await ask(r, r.tracks.map((t) => t.sent), { originals: r.tracks })]);
    }
    for (const [kind, r, out] of done) {
      assert.deepEqual([out.state, out.released, out.status, out.notices], ['playable', 4, 'fulfilled', 1], `${kind} ${JSON.stringify(out)}`);
      for (const t of r.tracks) {
        const row = (await playsAt(r, t)).split('|');
        const expected = stored(t.sent);
        assert.equal(row.at(-1), sha(expected.bytes).toString('hex'), `${kind} ${t.disc}-${t.no}`);
        assert.deepEqual(Int32Array.from(frames(expected.bytes, t.pcm).flatMap((f) => [...f.pcm])), t.pcm.pcm);
      }
    }
    // Asking again neither publishes twice nor interrupts what plays.
    const [, r] = done[0];
    const before = await Promise.all(r.tracks.map((t) => playsAt(r, t)));
    const again = await ask(r, r.tracks.map((t) => t.sent), { originals: r.tracks });
    assert.deepEqual([again.state, again.released, again.status, again.notices, again.opened, again.masters_opened],
      ['playable', 4, 'fulfilled', 1, 0, 0], JSON.stringify(again));
    assert.deepEqual(await Promise.all(r.tracks.map((t) => playsAt(r, t))), before);
  });

  await t.test('the intake records pinned originals and publishes nothing', async () => {
    const r = echo('intake-only', codes.all);
    await listed(r);
    const calls = storage.calls.length;
    const plan = r.tracks.map((t, n) => master(r, t.original, { disc: t.disc, track: t.no, recording: t.recording, n }));
    const first = await intake(r.name, plan, r.tracks.map((t) => t.original));
    const again = await intake(r.name, plan, r.tracks.map((t) => t.original));
    assert.deepEqual(first.references, r.tracks.map(() => ({ Ok: true })), JSON.stringify(first));
    assert.deepEqual([again.references, again.opened], [r.tracks.map(() => ({ Ok: false })), 0], 'replay downloads nothing');
    assert.equal(storage.calls.length, calls, 'the intake uploads nothing');
    assert.equal(await sql(`SELECT count(*) FROM public.tracks WHERE release_id = '${r.release}'`), '0');
    assert.equal(await sql(`SELECT string_agg(DISTINCT metadata -> 'reference' ->> 'licence', ',') FROM public.flac_imports
      WHERE release_id = '${r.release}'`), 'generated');
    for (const t of r.tracks) assert.equal(await playsAt(r, t), '');
  });

  await t.test('untrusted or conflicting originals record nothing', async () => {
    const r = echo('untrusted', codes.all);
    await listed(r);
    const [dawn, one, two, dusk] = r.tracks;
    const at = (t) => ({ disc: t.disc, track: t.no, recording: t.recording });
    const extra = Buffer.concat([dawn.original, Buffer.alloc(9)]);
    const longer = flac(samples({ seconds: 5, wave: 698, rate: dusk.pcm.rate }), {});
    const cases = {
      'bytes that are not the pinned ones': [[master(r, dawn.original, at(dawn))], [flip(dawn.original)]],
      'more bytes than pinned': [[master(r, dawn.original, at(dawn))], [extra]],
      'another recording than the edition lists there': [[master(r, dawn.original, { ...at(dawn), recording: dusk.recording })], [dawn.original]],
      'a position the edition does not list': [[master(r, dawn.original, { ...at(dawn), disc: 3 })], [dawn.original]],
      'another position\'s title': [[master(r, flac(dusk.pcm, { tags: ['TITLE=Dawn'] }), at(dusk))], [flac(dusk.pcm, { tags: ['TITLE=Dawn'] })]],
      'another length': [[master(r, longer, at(dusk))], [longer]],
      'no fingerprint, as production has': [[master(r, dawn.original, at(dawn))], [dawn.original], { fingerprint: false }],
    };
    const outs = {};
    for (const [label, [plan, bodies, fields]] of Object.entries(cases)) outs[label] = (await intake(label, plan, bodies, fields)).references[0];
    // With 1-1 recorded, its audio under 2-2's title, or another original at 1-1, is refused.
    outs.recorded = (await intake('dawn', [master(r, dawn.original, at(dawn))], [dawn.original])).references[0];
    const posing = flac(dawn.pcm, { tags: ['TITLE=Dusk'] });
    outs['another position\'s audio'] = (await intake('posing', [master(r, posing, at(dusk))], [posing])).references[0];
    const occupied = await intake('occupied', [master(r, one.original, at(dawn))], [one.original]);
    outs['an original where another is recorded'] = [occupied.references[0], occupied.opened];
    const plans = {
      'two masters at one position': [master(r, one.original, at(one)), master(r, two.original, at(one))],
      'an unknown licence': [master(r, one.original, { ...at(one), licence: 'CC-BY-4.0' })],
      'a plain http host': [{ ...master(r, one.original, at(one)), url: 'http://masters.fixture.test/0' }],
      'an unknown field': [{ ...master(r, one.original, at(one)), title: 'Echo' }],
    };
    for (const [label, plan] of Object.entries(plans)) outs[label] = (await intake(label, plan, [one.original])).plan;
    const ask1 = await ask(r, r.tracks.map((t) => t.sent));
    assert.deepEqual(outs, {
      'bytes that are not the pinned ones': { Err: 'fulfilment_download_changed' },
      'more bytes than pinned': { Err: 'fulfilment_download_changed' },
      'another recording than the edition lists there': { Err: 'fulfilment_reference_edition_conflict' },
      'a position the edition does not list': { Err: 'fulfilment_reference_unlisted' },
      'another position\'s title': { Err: 'fulfilment_reference_refused' },
      'another length': { Err: 'fulfilment_reference_refused' },
      'no fingerprint, as production has': { Err: 'fulfilment_fingerprint_unavailable' },
      recorded: { Ok: true },
      'another position\'s audio': { Err: 'fulfilment_reference_refused' },
      'an original where another is recorded': [{ Err: 'fulfilment_reference_occupied' }, 0],
      'two masters at one position': 'invalid', 'an unknown licence': 'invalid', 'a plain http host': 'invalid',
      'an unknown field': 'invalid',
    });
    assert.equal(await sql(`SELECT count(*) FROM public.flac_imports WHERE release_id = '${r.release}'`), '1');
    nothing(ask1, 'one reference of four');
  });

  await t.test('a late original is fetched again each cron, and the release completes once it arrives', async () => {
    const r = echo('late-original', codes.partial);
    await listed(r);
    const dusk = at(r, 2, 2);
    const first = await ask(r, r.tracks.map((t) => t.sent), { originals: r.tracks, down: [dusk] });
    // A week on, the request is matched again and the host serves 2-2.
    await sql(`UPDATE public.fulfilment_jobs SET job = jsonb_set(job, '{due_at}', '0') WHERE request_id = 'rq-${r.name}'`);
    const retry = await ask(r, r.tracks.map((t) => t.sent), { originals: r.tracks });
    const replay = await ask(r, r.tracks.map((t) => t.sent), { originals: r.tracks });
    nothing(first, 'without the 2-2 original');
    assert.equal(first.state, 'failed:not_on_source');
    assert.deepEqual(first.trail[0], 'intake [{"Ok":true},{"Ok":true},{"Ok":true},{"Err":"link_gone"}]', JSON.stringify(first));
    assert.deepEqual([retry.state, retry.released, retry.status, retry.notices, retry.masters_opened],
      ['playable', 4, 'fulfilled', 1, 2], JSON.stringify(retry));
    assert.deepEqual([replay.state, replay.released, replay.notices, replay.opened, replay.masters_opened],
      ['playable', 4, 1, 0, 0], JSON.stringify(replay));
  });

  await t.test('a malformed job beside a valid one stalls nothing', async () => {
    const bad = `rq-malformed-${randomUUID()}`;
    const job = JSON.stringify({ request_id: bad, target: { kind: 'release', mbid: randomUUID() }, origin: 'human',
      priority: 0, state: { state: 'from-a-later-version' }, due_at: 0, created_at: 0, version: 0 });
    await sql(`INSERT INTO public.fulfilment_jobs (request_id, job, holds_slot) VALUES ('${bad}', '${job}', false)`);
    const r = echo('beside-malformed', codes.all);
    await listed(r);
    const out = await ask(r, r.tracks.map((t) => t.sent), { originals: r.tracks });
    const kept = await sql(`SELECT job::text FROM public.fulfilment_jobs WHERE request_id = '${bad}'`);
    await sql(`DELETE FROM public.fulfilment_jobs WHERE request_id = '${bad}'`);
    assert.deepEqual([out.state, out.released, out.status, out.notices, out.error], ['playable', 4, 'fulfilled', 1, null], JSON.stringify(out));
    assert.deepEqual(JSON.parse(kept), JSON.parse(job), 'the malformed job is left as it was');
  });

  await t.test('new imports wait untouched until each login may run them, and a refusal while ready stays one', async () => {
    const ready = async () => { const out = await run('ready', {}); return [out.delivery, out.intake]; };
    const record = `public.flac_import_record(TEXT, UUID, UUID, UUID, TEXT, UUID, INTEGER, INTEGER, UUID, BYTEA, BIGINT,
      JSONB, JSONB, BYTEA, TEXT, BYTEA, BIGINT, BYTEA, INTEGER, SMALLINT, SMALLINT, INTEGER, BIGINT, TEXT, BYTEA)`;
    const denied = {};
    for (const [role, relation] of [[writer, 'flac_imports'], [writer, 'flac_decoded_objects'],
      [api, 'request_fulfilment_references'], [api, 'request_fulfilment_decoded']]) {
      denied[`${role} ${relation}`] = await refused(`SET ROLE ${role}; SELECT FROM public.${relation} LIMIT 1`);
    }
    const before = await ready();
    const r = album('rollout', [[1, 1, 'Wait', 392], [1, 2, 'Go', 440]], codes.all, 44100);
    await listed(r);
    const [shut, open] = [release('rollout-shut'), release('rollout-open')];
    const body = flac(samples({ seconds: 2, wave: 494 }), {});
    // One grant of the storage interface the writer lacks is enough to wait.
    await sql(`REVOKE EXECUTE ON FUNCTION ${record} FROM ${writer}`);
    const gap = {};
    try {
      gap.ready = await ready();
      gap.member = await submit(shut, [body], { approve: 0, owner: member });
      gap.request = await ask(r, r.tracks.map((t) => t.sent), { originals: r.tracks });
      gap.job = JSON.parse(await sql(`SELECT job FROM public.fulfilment_jobs WHERE request_id = 'rq-${r.name}'`));
      await sql(`REVOKE EXECUTE ON FUNCTION ${record} FROM ${api}`);
      gap.both = await ready();
      gap.intake = await intake(r.name, [master(r, body, { n: 0 })], [body]);
    } finally {
      await sql(`GRANT EXECUTE ON FUNCTION ${record} TO ${writer}, ${api}`);
    }
    const after = await ready();
    const done = await ask(r, r.tracks.map((t) => t.sent), { originals: r.tracks });
    const replay = await ask(r, r.tracks.map((t) => t.sent), { originals: r.tracks });
    const refusal = await submit(open, [body], { approve: 0, owner: member });
    for (const [what, error] of Object.entries(denied)) assert.match(error, /permission denied/, what);
    assert.deepEqual([before, gap.ready, gap.both, after], [[true, true], [false, true], [false, false], [true, true]]);
    assert.deepEqual(gap.member.error, ['fulfilment_imports_not_ready', true], JSON.stringify(gap.member));
    assert.deepEqual([gap.request.trail, gap.request.state, gap.request.opened, gap.request.masters_opened],
      [['fulfilment_imports_not_ready'], 'queued', 0, 0], JSON.stringify(gap.request));
    nothing(gap.request, 'while not ready');
    assert.equal(gap.job.attempts, 0, JSON.stringify(gap.job));
    assert.deepEqual([gap.intake.references, gap.intake.opened], [{ Err: 'fulfilment_imports_not_ready' }, 0]);
    assert.deepEqual([done.trail[0], done.state, done.released, done.status, done.notices],
      ['intake [{"Ok":true},{"Ok":true}]', 'playable', 2, 'fulfilled', 1], JSON.stringify(done));
    for (const t of r.tracks) {
      assert.equal((await playsAt(r, t)).split('|').at(-1), sha(stored(t.sent).bytes).toString('hex'), `${t.disc}-${t.no}`);
    }
    assert.deepEqual([replay.state, replay.released, replay.notices, replay.opened, replay.masters_opened],
      ['playable', 2, 1, 0, 0], JSON.stringify(replay));
    assert.deepEqual(refusal.error, ['fulfilment_ingest_refused', false], JSON.stringify(refusal));
    assert.equal(await imports(shut) + await imports(open), 0);
  });

  await t.test('a single, an EP and an album that share audio each complete from their originals, and a missing track holds its release', async () => {
    const lp = echo('lp', codes.none);
    const [dawn, , , dusk] = lp.tracks;
    const single = album('single', [[1, 1, dawn]]);
    const ep = album('ep', [[1, 1, dawn], [1, 2, 'Noon', 554], [1, 3, dusk]], codes.all);
    const gap = echo('gap', codes.none);
    const outs = {};
    for (const r of [lp, single, ep]) {
      await listed(r);
      outs[r.name] = await ask(r, r.tracks.map((t) => t.sent), { originals: r.tracks });
    }
    await listed(gap);
    outs.gap = await ask(gap, gap.tracks.map((t) => t.sent), { originals: gap.tracks, deliver: gap.tracks.slice(0, 3) });
    for (const r of [lp, single, ep]) {
      const out = outs[r.name];
      assert.deepEqual([out.state, out.released, out.status, out.notices], ['playable', r.tracks.length, 'fulfilled', 1], `${r.name} ${JSON.stringify(out)}`);
    }
    nothing(outs.gap, 'a delivery without 2-2');
    const object = async (r, t) => (await playsAt(r, t)).split('|')[1];
    assert.equal(await object(single, single.tracks[0]), await object(lp, dawn), 'the single plays the album\'s stored Dawn');
    assert.equal(await object(ep, ep.tracks[2]), await object(lp, dusk), 'the EP plays the album\'s stored Dusk');
    assert.notEqual(await object(ep, ep.tracks[1]), undefined);
  });

  await t.test('a catalogue refresh cannot carry a reference over to another recording', async () => {
    for (const when of ['before', 'held']) {
      const r = album(`refresh-${when}`, [[1, 1, 'Dawn', 313], [1, 2, 'Dusk', 419]], codes.all);
      await listed(r);
      await referenced(r);
      const t = r.tracks[1], replacement = randomUUID();
      // Same position, title and code, a millisecond apart.
      const refresh = `INSERT INTO public.mb_recording (mbid, release_mbid, title, duration_ms)
          VALUES ('${replacement}', '${r.release}', 'Dusk', ${t.ms + 1});
        UPDATE public.mb_track SET recording_mbid = '${replacement}'
          WHERE release_mbid = '${r.release}' AND (medium_no, track_no) = (1, 2);
        UPDATE public.mb_recording_isrc SET recording_mbid = '${replacement}' WHERE recording_mbid = '${t.recording}'`;
      if (when === 'before') {
        await sql(refresh);
        const pin = (recording) => master(r, t.original, { disc: 1, track: 2, recording });
        const replay = await intake(r.name, [pin(t.recording)], [t.original]);
        assert.deepEqual(replay.references, [{ Err: 'fulfilment_reference_edition_conflict' }]);
        assert.equal(replay.opened, 0);
        const changed = await intake(r.name, [pin(replacement)], [t.original]);
        assert.deepEqual(changed.references, [{ Err: 'fulfilment_reference_occupied' }]);
      }
      const out = await ask(r, r.tracks.map((t) => t.sent), when === 'held' ? { tamper: refresh } : {});
      assert.equal(await sql(`SELECT recording_mbid FROM public.mb_track
        WHERE release_mbid = '${r.release}' AND (medium_no, track_no) = (1, 2)`), replacement);
      if (when === 'held') assert.ok(out.trail.includes('ingesting'));
      nothing(out, when);
      assert.equal(out.state, 'failed:not_on_source');
    }
  });

  await t.test('a proof that no longer binds the exact audio, edition and position releases nothing', async () => {
    const job = (r) => `UPDATE public.fulfilment_jobs SET job = `;
    const where = (r) => ` WHERE request_id = 'rq-${r.name}'`;
    const cases = {
      // Another original recorded at 1-1 after the files were checked.
      'stale reference': (r) => `INSERT INTO public.flac_imports (import_id, environment_id, library_id, principal_id, job_id,
          release_id, medium_no, track_no, recording_id, received_sha256, received_bytes, source, metadata,
          declared_md5, rejected_reason, stored_sha256, stored_bytes, decoded_sha256, sample_rate, bits_per_sample,
          channel_count, channel_mask, sample_count, fingerprint_version, fingerprint)
        SELECT gen_random_uuid(), environment_id, library_id, principal_id, 'reference-late', release_id, medium_no,
          track_no, recording_id, received_sha256, received_bytes, source, metadata, declared_md5, rejected_reason,
          stored_sha256, stored_bytes, sha256(decoded_sha256), sample_rate, bits_per_sample, channel_count,
          channel_mask, sample_count, fingerprint_version, fingerprint
        FROM public.flac_imports WHERE release_id = '${r.release}' AND metadata ? 'reference'
          AND (medium_no, track_no) = (1, 1)`,
      'proof for another position': (r) => `${job(r)}jsonb_set(job, '{state,files,0,proof,at}', '[2, 2]')${where(r)}`,
      'proof for another edition': (r) => `${job(r)}jsonb_set(job, '{state,files,0,proof,release_mbid}',
          '"${randomUUID()}"')${where(r)}`,
      'proof without recording': (r) => `${job(r)}job #- '{state,files,0,proof,recording}'${where(r)}`,
      'proof for another recording': (r) => `${job(r)}jsonb_set(job, '{state,files,0,proof,recording}',
          '"${randomUUID()}"')${where(r)}`,
      'proof missing': (r) => `${job(r)}job #- '{state,files,0,proof}'${where(r)}`,
      'incomplete proof': (r) => `${job(r)}job #- '{state,files,0,proof,audio}'${where(r)}`,
    };
    const outs = {};
    for (const [label, tamper] of Object.entries(cases)) {
      const r = echo(`stale-${label.replaceAll(' ', '-')}`, codes.all);
      await listed(r);
      await referenced(r);
      outs[label] = await ask(r, r.tracks.map((t) => t.sent), { tamper: tamper(r) });
    }
    for (const [label, out] of Object.entries(outs)) {
      assert.equal(out.tampered, true, `${label}: ${JSON.stringify(out)}`);
      nothing(out, label);
    }
  });

  await t.test('legacy-equivalent storage of the received files, for the before measurement', async () => {
    report.before = [];
    for (const [name, bytes] of [['a', files.a], ['recompressed', files.recompressed], ['retagged', files.retagged], ['long', files.long]]) {
      const out = await run('upload', { request: `legacy-${name}`, library: 3 }, [bytes]);
      assert.deepEqual(out.uploaded, { Ok: null });
      report.before.push({ name, bytes: bytes.length, upload_ms: out.wall_ms });
    }
    report.storage.libraries = await sql(`SELECT w.library_id, count(*), sum(w.plaintext_bytes),
        count(*) FILTER (WHERE u.decoded_sha256 IS NOT NULL OR d.object_id IS NOT NULL), count(*) FILTER (WHERE u.object_id IS NOT NULL AND u.decoded_sha256 IS NULL)
      FROM public.storage_validated_digest_winners w
      LEFT JOIN public.flac_import_uploads u USING (object_id) LEFT JOIN public.flac_decoded_objects d USING (object_id)
      GROUP BY 1 ORDER BY 1`);
  });

  await t.test('the 0109 rollback runs with uploads stopped and leaves published tracks playing', async () => {
    storage.stopped = true;
    const calls = storage.calls.length;
    const rollback = join(__dirname, 'flac_import_identity_rollback.sql');
    const migration = join(__dirname, '../../../../migrations/0109_flac_import_identity.sql');
    const file = (path, ...vars) => promisify(execFile)('psql', [...psqlArgs, ...vars, '-f', path], { env: psqlEnv });
    await assert.rejects(file(rollback), /new-import rows exist/);
    assert.equal(await sql("SELECT to_regclass('public.flac_imports') IS NOT NULL"), 't');
    // The views over the new-import tables go first, as the storage interface's own revert does.
    await sql('DROP VIEW public.request_fulfilment_references, public.request_fulfilment_decoded');
    await file(rollback, '-v', 'discard_flac_import_rows=on');
    assert.equal(await sql("SELECT to_regclass('public.flac_imports') IS NULL"), 't');
    for (const r of [A, C, N]) assert.notEqual(await playable(r), '', r.name);
    await file(migration);
    assert.equal(await sql('SELECT count(*) FROM public.flac_imports'), '0');
    for (const r of [A, C, N]) assert.notEqual(await playable(r), '', r.name);
    assert.equal(storage.calls.length, calls, 'no upload ran');
  });
});

if (process.env.FULFILMENT_IMPORT_REPORT) {
  process.on('exit', () => writeFileSync(process.env.FULFILMENT_IMPORT_REPORT, JSON.stringify(report, null, 2)));
}
