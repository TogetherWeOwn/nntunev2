import assert from 'node:assert/strict';
import { X509Certificate } from 'node:crypto';
import { test } from 'node:test';
import { rootCertificates } from 'node:tls';
import { provisionReader } from './production-mb-reader.mjs';

const account = 'a'.repeat(32);
const stageId = 'f446a99b2ae147549049d6d02298eb48';
const prodId = 'b'.repeat(32);
const ca = 'c1111111-1111-4111-8111-111111111111';
const branch = 'fixture12345';
const host = 'fixture.postgres.psdb.cloud';
const origin = { host, database: 'postgres', scheme: 'postgres', port: 5432 };
const env = { CLOUDFLARE_ACCOUNT_ID: account, PLANETSCALE_ORG: 'fixture', PRODUCTION_DB_CA_CERTIFICATE_ID: ca,
  PRODUCTION_MB_DB_HOST: host, PRODUCTION_MB_BRANCH_ID: branch, PRODUCTION_MB_DB_OID: '5',
  PRODUCTION_MB_ADMIN_LOGIN: `admin.${branch}`, PRODUCTION_MB_ADMIN_PASSWORD: 'synthetic',
  PRODUCTION_MB_STAGING_DB_LOGIN: `staging.${branch}` };
const certificates = rootCertificates.find(pem => new X509Certificate(pem).fingerprint256 ===
  '96:BC:EC:06:26:49:76:F3:74:60:77:9A:CF:28:C5:A7:CF:E8:A3:C0:AA:E1:1A:8F:FC:EE:05:C0:BD:DF:08:C6');

function fixture({ stageCap = 60, roleExists = false, foreignOrigin = false, directReader = 't', liveCap = 5 } = {}) {
  const writes = [];
  const sqlCalls = [];
  const stage = { id: stageId, origin: { ...origin, user: env.PRODUCTION_MB_STAGING_DB_LOGIN },
    caching: { disabled: true }, mtls: {}, origin_connection_limit: stageCap };
  let production;
  const cf = async (path, method, body) => {
    if (path.endsWith('/associations')) return { result: [{ service: 'hyperdrive', status: 'active' }] };
    if (path.endsWith(`/mtls_certificates/${ca}`)) return { result: { id: ca, ca: true, certificates } };
    if (path.endsWith('?per_page=50&page=1')) {
      return { result: foreignOrigin ? [stage, { id: 'foreign', origin }] : [stage] };
    }
    if (path.endsWith(`/${stageId}`)) {
      if (method === 'PATCH') {
        assert.deepEqual(body, { origin_connection_limit: 5 });
        writes.push('staging-cap');
        stage.origin_connection_limit = body.origin_connection_limit;
      }
      return { result: stage };
    }
    if (path.endsWith(`/${prodId}`)) return { result: { ...production, origin_connection_limit: liveCap } };
    assert.equal(method, 'POST');
    writes.push('production-pool');
    const { password, ...readOrigin } = body.origin;
    assert.equal(password, 'synthetic-reader');
    production = { ...body, origin: readOrigin, id: prodId };
    return { result: production };
  };
  const ps = async (path, method, body) => {
    if (path.endsWith('/branches/main')) return { id: branch, name: 'main', ready: true };
    if (path.endsWith('/roles?per_page=100')) {
      return { data: roleExists ? [{ name: 'nntune_mb_production_reader' }] : [] };
    }
    assert.equal(method, 'POST');
    assert.deepEqual(body, { name: 'nntune_mb_production_reader', inherited_roles: [], with_replication: false });
    writes.push('create-reader');
    return { ...body, branch: { id: branch }, username: `reader.${branch}`, password: 'synthetic-reader',
      access_host_url: host, database_name: 'postgres' };
  };
  const sql = (_pins, login, _password, statement) => {
    sqlCalls.push(statement);
    if (statement.includes('ALTER ROLE')) writes.push('grant-reader');
    return login === `reader.${branch}` ? directReader : 't';
  };
  return { writes, sqlCalls, run: () => provisionReader(env, cf, ps, sql) };
}

test('admits only a limited read login and caps staging before provisioning production', async () => {
  const { run, writes, sqlCalls } = fixture();
  assert.deepEqual(await run(), { hyperdrive: prodId, database: 'postgres', pool_cap: 5, reader_connection_limit: 6 });
  assert.deepEqual(writes, ['create-reader', 'grant-reader', 'staging-cap', 'production-pool']);
  assert.match(sqlCalls[0], /reserved_connections[\s\S]*>= 22/);
  assert.match(sqlCalls[1], /ALTER ROLE "reader" NOINHERIT CONNECTION LIMIT 6/);
  assert.match(sqlCalls[1], /GRANT SELECT ON public\.mb_artist,.*public\.mb_url TO "reader"/);
  assert.match(sqlCalls[2], /pg_auth_members/);
  assert.match(sqlCalls[2], /has_any_column_privilege/);
});

test('leaves the provider unchanged when the role or mirror target is ambiguous', async () => {
  for (const options of [{ roleExists: true }, { foreignOrigin: true }, { stageCap: 20 }]) {
    const { run, writes } = fixture(options);
    await assert.rejects(run, /inventory/);
    assert.deepEqual(writes, []);
  }
});

test('requires direct reader access before changing pools and exact provider readback after create', async () => {
  const unauthenticated = fixture({ directReader: 'f' });
  await assert.rejects(unauthenticated.run, /direct TLS or privilege verification/);
  assert.deepEqual(unauthenticated.writes, ['create-reader', 'grant-reader']);
  const wrongCap = fixture({ liveCap: 6 });
  await assert.rejects(wrongCap.run, /config readback differs/);
});
