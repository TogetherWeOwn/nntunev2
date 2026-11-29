'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { createHash, X509Certificate } = require('node:crypto');
const { once } = require('node:events');
const { readFileSync } = require('node:fs');
const { createServer } = require('node:net');
const { join } = require('node:path');
const { test } = require('node:test');
const { cleanupTarget, invoke, run: launchCleanup, stockOrigin } = require('../../../../.github/scripts/staging_trial_cleanup.cjs');
const { withStockTransport } = require('../../../../.github/scripts/staging_trial_cleanup_transport.cjs');

const db = 'nntunev2_staging';
const role = 'trial_cleanup_fixture';
const stockHost = 'nntune-trial-db-op.nntune.com';
const uri = `postgresql://${role}:disposable-cleanup-password@127.0.0.1:5432/${db}?sslmode=require`;
const sha = (raw) => createHash('sha256').update(raw).digest('hex');
const id = (n) => `10000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const keyId = (uuid) => uuid.replaceAll('-', '');
const provider = {
  environment: id(1), library: id(2), configuration: id(3), root_version: id(4),
  bucket: 'nntunev2-private-fixtures-staging', endpoint: 'https://cleanup-s3.example.test', region: 'fixture-region',
};
const cleanupAccessKey = 'FIXTUREACCESS';
const s3 = JSON.stringify({ access_key: cleanupAccessKey, secret_key: 'synthetic-version-secret' });
const preflightS3 = JSON.stringify({ access_key: 'PREFLIGHTACCESS', secret_key: 'synthetic-preflight-secret' });
const scope = {
  provider, database_host: '127.0.0.1', database_port: 5432, database_role: role, s3_credential_sha256: sha(s3),
  object: id(5), generation: id(6), map: id(7), track: id(8), session: id(9),
  job: 'cleanup-fixture-job', issuer: 'cleanup-issuer', invite: 1931,
  media_version: 'media/selected+version', page_version: 'page?selected&version',
  cutoff: Math.floor(Date.now() / 1000) - 30,
};
const selected = {
  ...scope,
  provider: { ...provider, environment: id('a'), library: id('b'), configuration: id('c'), root_version: id('d') },
  object: id('e'), generation: id('f'), map: id(0), track: id('10'), session: id('11'),
  job: 'cleanup-selected-job', issuer: 'cleanup-selected-issuer', invite: 1932,
};
const media = (target) => `media/${keyId(target.object)}/${keyId(target.generation)}`;
const page = (target) => `media-digests/${keyId(target.object)}/${keyId(target.generation)}/${keyId(target.map)}/00000000`;
const expectedRequests = (target) => [
  ['DELETE', media(target), target.media_version], ['HEAD', media(target), target.media_version],
  ['DELETE', page(target), target.page_version], ['HEAD', page(target), target.page_version],
].map(([method, key, version]) => ({ method, key, version, valid: true }));
const mediaKey = media(scope);
const pageKey = page(scope);
const siblingKey = `media/${keyId(id('12'))}/${keyId(id('13'))}`;
const psql = (database, ...args) => execFileSync('psql', [
  '-XqAt', '-h', '127.0.0.1', '-p', '5432', '-U', 'postgres', '-d', database,
  '-v', 'ON_ERROR_STOP=1', ...args,
], { env: { PATH: process.env.PATH, PGPASSWORD: 'ci-throwaway' }, encoding: 'utf8', timeout: 15_000 }).trim();

function seed(target) {
  const { provider: storage } = target;
  const vars = {
    env: storage.environment, lib: storage.library, root: storage.root_version, config: storage.configuration,
    object: target.object, generation: target.generation, map: target.map, track: target.track, session: target.session,
    invite: target.invite, issuer: target.issuer, listener: `${target.issuer}-listener`, job: target.job,
    bucket: storage.bucket, media_key: media(target), media_version: target.media_version, page_version: target.page_version,
  };
  psql(db, ...Object.entries(vars).flatMap(([k, v]) => ['-v', `${k}=${v}`]),
    '-f', join(__dirname, 'private_trial_cleanup_publication.sql'));
}

function readPublication(target) {
  return JSON.parse(psql(db, '-c', `SELECT jsonb_build_object(
    'winner', (SELECT to_jsonb(w) FROM public.storage_validated_digest_winners w WHERE object_id = '${target.object}'),
    'admission', (SELECT to_jsonb(a) FROM public.private_library_admissions a WHERE object_id = '${target.object}'),
    'reference', (SELECT to_jsonb(r) FROM public.storage_validated_digest_references r WHERE object_id = '${target.object}'),
    'source', (SELECT to_jsonb(s) FROM public.catalogue_s3_sources s WHERE object_id = '${target.object}')
  )`));
}

test('the cleanup scope chooses the route and stock pins retain their exact identity', () => {
  const hostname = stockHost;
  const hash = 'a'.repeat(64);
  const pins = `{"kind":"selfhost-pg18","routes":{"direct":["${hostname}",5432]},
    "database_oid":16387,"system_identifier":18446744073709551615,"ca_sha256":"${hash}","server_sha256":"${hash}"}`;
  const env = { CLEANUP_STOCK_PINS: pins, CLEANUP_STOCK_CA: 'synthetic CA' };
  const scoped = (host) => {
    const raw = JSON.stringify({ database_host: host });
    return { ...env, CLEANUP_SCOPE: raw, CLEANUP_SCOPE_SHA256: sha(raw) };
  };
  assert.equal(cleanupTarget(scoped(hostname)), 'stock');
  assert.equal(cleanupTarget(scoped('cleanup.example.test')), 'direct');
  assert.equal(cleanupTarget({ ...scoped(hostname), CLEANUP_SCOPE_SHA256: hash }), null);
  assert.deepEqual(stockOrigin(env)?.route, {
    hostname, origin_port: 5432, database_oid: 16387, system_identifier: '18446744073709551615',
  });
  for (const invalid of [
    '{', 'null', pins.replace(hostname, 'cleanup.example.test'), pins.replace('5432', '5433'),
    pins.replace('16387', '16494'), pins.replace('16387', '16500'),
    pins.replace('18446744073709551615', '18446744073709551616'),
    pins.replace('18446744073709551615', '"18446744073709551615"'),
  ]) {
    assert.equal(stockOrigin({ ...env, CLEANUP_STOCK_PINS: invalid }), null);
  }
});

test('the stock startup deadline includes an active TLS handshake', { timeout: 14_000 }, async () => {
  const ca = readFileSync(process.env.NODE_EXTRA_CA_CERTS, 'ascii');
  const fingerprint = sha(new X509Certificate(ca).raw);
  const startedAt = performance.now();
  let sawTlsHandshake = false;
  const origin = createServer((socket) => {
    socket.once('data', () => {
      if (performance.now() - startedAt < 6000) {
        socket.end();
        return;
      }
      socket.once('data', (record) => { sawTlsHandshake = record[0] === 0x16; });
      socket.write('S');
    });
  }).listen(0, '127.0.0.1');
  await once(origin, 'listening');
  try {
    await assert.rejects(withStockTransport({
      port: origin.address().port, hostname: stockHost, ca, caSha256: fingerprint, leafSha256: fingerprint,
    }, () => assert.fail('cleanup started before TLS completed')), { name: 'AbortError' });
    assert.ok(sawTlsHandshake, 'the origin must receive a TLS handshake record before timeout');
    assert.ok(performance.now() - startedAt < 10_000, 'TLS must share the startup deadline');
  } finally {
    await new Promise((resolve) => origin.close(resolve));
  }
});

test('isolates approved cleanup and recovers the same fixture', { timeout: 120_000 }, async (t) => {
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  assert.equal(process.env.RUNNER_ENVIRONMENT, 'github-hosted');
  assert.ok(process.env.PRIVATE_TRIAL_CLEANUP_BUNDLE);
  // The Worker release job clones the migrated schema before the upload fixture runs.
  try {
    psql(db, '-f', join(__dirname, 'private_trial_cleanup_runner.sql'));
    seed(scope);
    scope.database_role_oid = Number(psql(db, '-c', "SELECT oid FROM pg_roles WHERE rolname = 'trial_cleanup_fixture'"));
    selected.database_role_oid = scope.database_role_oid;
    assert.ok(scope.database_role_oid > 0);
    const state = () => psql(db, '-c', `SELECT
      (SELECT deleting_at IS NOT NULL FROM public.storage_validated_digest_winners WHERE object_id = '${scope.object}'),
      (SELECT count(*) FROM public.private_library_admissions),
      (SELECT count(*) FROM public.storage_validated_digest_references WHERE object_id = '${scope.object}'),
      (SELECT count(*) FROM public.catalogue_s3_sources)`);
    const versions = new Map([[mediaKey, new Set([scope.media_version, 'other-media'])],
      [pageKey, new Set([scope.page_version, 'other-page'])], [siblingKey, new Set(['sibling-version'])]]);
    const calls = [];
    let interrupt = true;
    const storageOrigin = (requests, interruptHead = () => false) => async (req) => {
      const url = new URL(req.url);
      const prefix = `/${provider.bucket}/`;
      const key = url.pathname.slice(prefix.length);
      const version = url.searchParams.get('versionId');
      // A rejected attempt stays visible and cannot stand in for a valid request.
      const attempt = { method: req.method, key, version, valid: false };
      requests.push(attempt);
      assert.equal(url.origin, provider.endpoint);
      assert.ok(url.pathname.startsWith(prefix));
      assert.ok(version);
      assert.deepEqual([...url.searchParams], [['versionId', version]]);
      assert.match(req.headers.get('authorization'), /Credential=FIXTUREACCESS\//);
      assert.ok(versions.has(key));
      assert.ok(req.method === 'DELETE' || req.method === 'HEAD');
      attempt.valid = true;
      if (req.method === 'DELETE') {
        versions.get(key).delete(version);
        return new Response(null, { status: 204 });
      }
      if (interruptHead(key)) return new Response(null, { status: 503 });
      return new Response(null, { status: versions.get(key).has(version) ? 200 : 404 });
    };
    const origin = storageOrigin(calls, (key) => key === mediaKey && interrupt);
    const approvalFor = (selection) => ({
      provider: selection.provider, scope_sha256: sha(JSON.stringify(selection)), s3_access_key_sha256: sha(cleanupAccessKey),
    });
    const run = (selection = scope, overrides = {}, outbound = origin, launch = invoke) => {
      const raw = JSON.stringify(selection);
      return launch(process.env.PRIVATE_TRIAL_CLEANUP_BUNDLE, {
        CLEANUP_STAGE: 'staging', CLEANUP_SCOPE: raw, CLEANUP_SCOPE_SHA256: sha(raw),
        CLEANUP_APPROVAL: JSON.stringify(approvalFor(scope)), CLEANUP_S3: s3, CLEANUP_DATABASE_URL: uri, ...overrides,
      }, outbound);
    };
    const approved = (selection) => JSON.stringify(approvalFor(selection));
    const wrongVersion = { ...scope, page_version: 'other-page' };
    const wrongFixture = { ...scope, track: id('a') };
    const wrongCutoff = { ...scope, cutoff: scope.cutoff + 3600 };
    const wrongRole = { ...scope, database_role_oid: scope.database_role_oid + 1 };
    const controls = [
      ['missing invocation scope pin', scope, { CLEANUP_SCOPE_SHA256: '' }],
      ['wrong environment', scope, { CLEANUP_STAGE: 'production' }],
      ['wrong trusted provider', scope, { CLEANUP_APPROVAL: JSON.stringify({
        ...approvalFor(scope), provider: { ...provider, endpoint: 'https://foreign.example.test' },
      }) }],
      ['wrong recorded version', wrongVersion, { CLEANUP_APPROVAL: approved(wrongVersion) }],
      ['wrong recorded fixture', wrongFixture, { CLEANUP_APPROVAL: approved(wrongFixture) }],
      ['wrong DB identity', wrongRole, { CLEANUP_APPROVAL: approved(wrongRole) }],
      ['wrong DB target', scope, { CLEANUP_DATABASE_URL: uri.replace(db, 'nntune_ci') }],
      ['plaintext database connection', scope, { CLEANUP_DATABASE_URL: uri.replace('sslmode=require', 'sslmode=disable') }],
      ['wrong S3 authority', scope, { CLEANUP_S3: s3.replace('synthetic-version-secret', 'other-secret') }],
      ['before cohort cutoff', wrongCutoff, { CLEANUP_APPROVAL: approved(wrongCutoff) }],
    ];
    for (const [label, selection, overrides] of controls) {
      assert.equal(await run(selection, overrides), 'refused', label);
    }
    assert.equal(await run(), 'withheld', 'retention must withhold retirement');
    assert.equal(state(), 'f|1|1|1');
    assert.deepEqual(calls, []);

    psql(db, '-c', `UPDATE public.storage_validated_digest_winners SET retain_until = '-infinity'
      WHERE object_id = '${scope.object}'`);

    await t.test('retires the approved publication and preserves a second eligible publication', async () => {
      seed(selected);
      psql(db, '-c', `UPDATE public.storage_validated_digest_winners SET retain_until = '-infinity'
        WHERE object_id = '${selected.object}'`);
      const before = readPublication(selected);
      const companionBefore = readPublication(scope);
      for (const [target, publication] of [[selected, before], [scope, companionBefore]]) {
        assert.equal(publication.winner.deleting_at, null);
        assert.equal(publication.winner.retain_until, '-infinity');
        assert.equal(publication.admission.invite_id, target.invite);
        assert.equal(publication.reference.reference_id, target.track);
        assert.equal(publication.source.track_id, target.track);
      }
      // Opaque version IDs may match across keys. Both scopes have real rows and exact versions.
      const selectedMedia = media(selected);
      const selectedPage = page(selected);
      const companionVersions = structuredClone(versions);
      versions.set(selectedMedia, new Set([selected.media_version, 'other-media']));
      versions.set(selectedPage, new Set([selected.page_version, 'other-page']));
      const requests = [];
      const stockTarget = { ...selected, database_host: stockHost, database_role: 'nntune_trial_cleanup',
        database_role_oid: Number(psql(db, '-c', "SELECT oid FROM pg_roles WHERE rolname = 'nntune_trial_cleanup'")) };
      const databaseOid = Number(psql(db, '-c', 'SELECT oid FROM pg_database WHERE datname = current_database()'));
      const systemId = psql(db, '-c', 'SELECT system_identifier FROM pg_control_system()');
      const ca = readFileSync(process.env.NODE_EXTRA_CA_CERTS, 'ascii');
      const digest = new X509Certificate(ca).fingerprint256.replaceAll(':', '').toLowerCase();
      const runStock = (oid, systemIdentifier) => run(stockTarget, {
        CLEANUP_APPROVAL: approved(stockTarget),
        CLEANUP_DATABASE_URL: uri.replace(role, stockTarget.database_role).replace('127.0.0.1', stockHost),
        CLEANUP_STOCK_CA: ca, CLEANUP_ACCESS_PORT: '5432',
        CLEANUP_STOCK_PINS: JSON.stringify({ kind: 'selfhost-pg18', routes: { direct: [stockHost, 5432] },
          database_oid: oid, system_identifier: JSON.rawJSON(systemIdentifier), ca_sha256: digest, server_sha256: digest }),
      }, storageOrigin(requests), launchCleanup);
      assert.equal(await runStock(databaseOid + 1, systemId), 'refused');
      assert.equal(await runStock(databaseOid, '1'), 'refused');
      psql(db, '-c', 'REVOKE EXECUTE ON FUNCTION pg_catalog.pg_control_system() FROM nntune_trial_cleanup');
      assert.equal(await runStock(databaseOid, systemId), 'unconfirmed');
      psql(db, '-c', 'GRANT EXECUTE ON FUNCTION pg_catalog.pg_control_system() TO nntune_trial_cleanup');
      assert.deepEqual(requests, []);
      assert.deepEqual(readPublication(selected), before);
      assert.equal(await runStock(databaseOid, systemId), 'confirmed');
      assert.deepEqual(requests, expectedRequests(selected));
      const after = readPublication(selected);
      assert.equal(typeof after.winner.deleting_at, 'string');
      assert.deepEqual(after, {
        winner: { ...before.winner, deleting_at: after.winner.deleting_at },
        admission: null, reference: null, source: null,
      });
      assert.deepEqual(readPublication(scope), companionBefore);
      assert.deepEqual(versions, new Map([
        ...companionVersions,
        [selectedMedia, new Set(['other-media'])],
        [selectedPage, new Set(['other-page'])],
      ]));
    });

    const attempt = expectedRequests(scope);
    const partial = attempt.slice(0, 2);
    assert.equal(await run(), 'unconfirmed');
    assert.deepEqual(calls, partial);
    assert.equal(state(), 't|0|0|1');
    assert.equal(versions.get(mediaKey).has(scope.media_version), false);
    assert.equal(versions.get(pageKey).has(scope.page_version), true);
    const preflightScope = { ...scope, s3_credential_sha256: sha(preflightS3) };
    const continuationControls = [
      ['another upload attempt', { ...scope, session: id('a'), job: 'other-attempt' }],
      ['another fixture', wrongFixture],
      ['another version', wrongVersion],
      ['changed scope bytes with the original dispatch pin', wrongVersion, {
        CLEANUP_SCOPE_SHA256: approvalFor(scope).scope_sha256,
      }],
      ['missing scope', scope, { CLEANUP_SCOPE: '' }],
      ['missing approval', scope, { CLEANUP_APPROVAL: '' }],
      ['missing approved scope pin', scope, { CLEANUP_APPROVAL: JSON.stringify({ ...approvalFor(scope), scope_sha256: undefined }) }],
      ['missing approved key pin', scope, { CLEANUP_APPROVAL: JSON.stringify({ ...approvalFor(scope), s3_access_key_sha256: undefined }) }],
      ['storage preflight identity even with matching credential JSON pin', preflightScope, {
        CLEANUP_APPROVAL: approved(preflightScope), CLEANUP_S3: preflightS3,
      }],
    ];
    const expectContinuationRefused = async (label, selection, overrides) => {
      assert.equal(await run(selection, overrides), 'refused', label);
      assert.deepEqual(calls, partial, label);
      assert.equal(state(), 't|0|0|1', label);
    };
    for (const [label, selection, overrides] of continuationControls) {
      await expectContinuationRefused(label, selection, overrides);
    }
    // Use matching approval pins to exercise the independent database check.
    for (const [label, selection] of [
      ['unrecorded upload session', { ...scope, session: id('a') }],
      ['unrecorded upload job', { ...scope, job: 'other-attempt' }],
      ['unrecorded track', wrongFixture],
      ['unrecorded page version', wrongVersion],
    ]) {
      await expectContinuationRefused(label, selection, { CLEANUP_APPROVAL: approved(selection) });
    }

    assert.equal(await run(), 'unconfirmed', 'a retry without usable HEAD must stay pending');
    assert.deepEqual(calls, [...partial, ...partial]);
    assert.equal(state(), 't|0|0|1');

    interrupt = false;
    assert.equal(await run(), 'confirmed');
    assert.deepEqual(calls, [...partial, ...partial, ...attempt]);
    assert.equal(state(), 't|0|0|0');
    assert.deepEqual([...versions.get(mediaKey)], ['other-media']);
    assert.deepEqual([...versions.get(pageKey)], ['other-page']);
    assert.deepEqual([...versions.get(siblingKey)], ['sibling-version']);
  } finally {
    psql('postgres', '-c', 'DROP DATABASE IF EXISTS nntunev2_staging WITH (FORCE)');
    psql('postgres', '-c', 'DROP ROLE IF EXISTS trial_cleanup_fixture');
    psql('postgres', '-c', 'DROP ROLE IF EXISTS nntune_trial_cleanup');
  }
});
