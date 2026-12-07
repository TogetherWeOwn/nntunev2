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
const role = 'nntune_mb_production_reader';
const reader = `${role}.${branch}`;
const origin = { host, database: 'postgres', scheme: 'postgres', port: 5432 };
const env = { CLOUDFLARE_ACCOUNT_ID: account, PRODUCTION_DB_CA_CERTIFICATE_ID: ca,
  PRODUCTION_MB_DB_HOST: host, PRODUCTION_MB_BRANCH_ID: branch, PRODUCTION_MB_DB_OID: '5',
  PRODUCTION_MB_ADMIN_LOGIN: `admin.${branch}`, PRODUCTION_MB_ADMIN_PASSWORD: 'synthetic',
  PRODUCTION_MB_STAGING_DB_LOGIN: `staging.${branch}` };
const certificates = rootCertificates.find(pem => new X509Certificate(pem).fingerprint256 ===
  '96:BC:EC:06:26:49:76:F3:74:60:77:9A:CF:28:C5:A7:CF:E8:A3:C0:AA:E1:1A:8F:FC:EE:05:C0:BD:DF:08:C6');

function fixture({ stageCap = 60, admitSql = 't', extraOrigin, directReader = 't', liveCap = 5 } = {}) {
  const writes = [];
  const sqlCalls = [];
  const stage = { id: stageId, origin: { ...origin, user: env.PRODUCTION_MB_STAGING_DB_LOGIN },
    caching: { disabled: true }, mtls: {}, origin_connection_limit: stageCap };
  let production;
  let readerPassword;
  const cf = async (path, method, body) => {
    if (path.endsWith('/associations')) return { result: [{ service: 'hyperdrive', status: 'active' }] };
    if (path.endsWith(`/mtls_certificates/${ca}`)) return { result: { id: ca, ca: true, certificates } };
    if (path.endsWith('?per_page=50&page=1')) {
      return { result: extraOrigin ? [stage, { id: 'foreign', origin: { ...origin, ...extraOrigin } }] : [stage] };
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
    assert.equal(readOrigin.user, reader);
    assert.equal(password, readerPassword);
    production = { ...body, origin: readOrigin, id: prodId };
    return { result: production };
  };
  const sql = (_pins, login, password, statement) => {
    sqlCalls.push(statement);
    if (login === reader) {
      assert.match(password, /^[0-9a-f]{48}$/);
      assert.ok(sqlCalls.every(call => !call.includes(password)));
      readerPassword = password;
      return directReader;
    }
    if (statement.includes('CREATE ROLE')) writes.push('grant-reader');
    return admitSql;
  };
  return { writes, sqlCalls, run: () => provisionReader(env, cf, sql) };
}

test('admits only a limited read login and caps staging before provisioning production', async () => {
  const { run, writes, sqlCalls } = fixture({ extraOrigin: { user: 'reader.otherbranch1' } });
  assert.deepEqual(await run(), { hyperdrive: prodId, database: 'postgres', pool_cap: 5, reader_connection_limit: 6 });
  assert.deepEqual(writes, ['grant-reader', 'staging-cap', 'production-pool']);
  assert.match(sqlCalls[0], /reserved_connections[\s\S]*>= 22/);
  assert.match(sqlCalls[0], /SELECT WITH GRANT OPTION/);
  assert.match(sqlCalls[1], /CREATE ROLE nntune_mb_production_reader LOGIN NOINHERIT CONNECTION LIMIT 6 PASSWORD 'SCRAM-SHA-256\$4096:/);
  assert.match(sqlCalls[1], /'mb_artist',.*'mb_url'/);
  assert.match(sqlCalls[1], /GRANT SELECT ON %I\.%I TO %I/);
  assert.match(sqlCalls[1], /GRANT USAGE ON SCHEMA mb_pruned TO nntune_mb_production_reader/);
  assert.match(sqlCalls[2], /c.relname NOT IN \('mb_build_artifact', 'mb_cc0_refresh_state', 'mb_cutover_active'\)/);
  assert.match(sqlCalls[2], /pg_auth_members/);
  assert.match(sqlCalls[2], /has_any_column_privilege/);
  assert.match(sqlCalls[2], /default_transaction_read_only/);
});

test('leaves the provider unchanged when the role or mirror target is ambiguous', async () => {
  for (const options of [{ admitSql: 'f' }, { extraOrigin: { user: `reader.${branch}` } },
    { extraOrigin: { user: 'unknown' } }, { stageCap: 20 }]) {
    const { run, writes } = fixture(options);
    await assert.rejects(run, /inventory differs|origin admission refused/);
    assert.deepEqual(writes, []);
  }
});

test('requires direct reader access before changing pools and exact provider readback after create', async () => {
  const unauthenticated = fixture({ directReader: 'f' });
  await assert.rejects(unauthenticated.run, /direct TLS or privilege verification/);
  assert.deepEqual(unauthenticated.writes, ['grant-reader']);
  const wrongCap = fixture({ liveCap: 6 });
  await assert.rejects(wrongCap.run, /config readback differs/);
});

test('staging gate tolerates only the Web cold-load budget failing', async () => {
  const { readFileSync } = await import('node:fs');
  const { execFileSync } = await import('node:child_process');
  const workflow = readFileSync(new URL('../.github/workflows/production-mb-reader.yml', import.meta.url), 'utf8');
  const program = workflow.match(/actions\/runs\/\$run_id\/jobs\?per_page=100" --jq '\n([\s\S]*?\| \.head_sha)' \| grep -Fx "\$GITHUB_SHA"\n      - uses/)[1];
  const sha = 'a'.repeat(40);
  const journey = 'post-deploy-e2e / full journey (signup → library → meter → limits)';
  const step = (name, conclusion = 'success') => ({ name, conclusion });
  const steps = (cwv = 'failure', run = 'success', extra = []) => [step('Run full journey', run),
    step('Enforce journey evidence gate (all-skipped must fail)'), step('Enforce staging cold-load CWV', cwv),
    step('Record candidate admission receipt', 'skipped'), ...extra];
  const run = (jobs, total = jobs.length) => execFileSync('jq', ['-r', program], {
    input: JSON.stringify({ total_count: total, jobs }), encoding: 'utf8' }).trim();
  const job = (over = {}) => ({ name: journey, status: 'completed', conclusion: 'failure', head_sha: sha,
    steps: steps(), ...over });
  const other = conclusion => ({ name: 'staging-api', status: 'completed', conclusion, head_sha: sha, steps: [] });
  assert.equal(run([other('success'), other('skipped'), job()]), sha);
  assert.equal(run([other('success'), job({ conclusion: 'success', steps: steps('success') })]), sha);
  assert.equal(run([other('failure'), job()]), '');
  assert.equal(run([other('cancelled'), job()]), '');
  assert.equal(run([other('success')]), '');
  assert.equal(run([job(), job()]), '');
  assert.equal(run([job()], 101), '');
  assert.equal(run([job({ status: 'in_progress' })]), '');
  assert.equal(run([job({ steps: steps('failure', 'failure') })]), '');
  assert.equal(run([job({ steps: steps('skipped', 'skipped') })]), '');
  assert.equal(run([job({ steps: steps('failure', 'success', [step('Sanitize failure artifacts', 'failure')]) })]), '');
});
