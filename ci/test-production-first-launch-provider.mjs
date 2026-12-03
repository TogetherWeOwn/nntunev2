import assert from 'node:assert/strict';
import { X509Certificate } from 'node:crypto';
import { test } from 'node:test';
import { rootCertificates } from 'node:tls';
import { checkHyperdrive, cloudflare, provisionHyperdrive, WorkerVersionRetirementError } from './production-first-launch-provider.mjs';

test('Worker version retirement refusal retains only status and bounded numeric error codes', async () => {
  const path = `/accounts/${'a'.repeat(32)}/workers/workers/${'b'.repeat(32)}/versions/c1111111-1111-4111-8111-111111111111`;
  const deployment = `/accounts/${'a'.repeat(32)}/workers/scripts/nntune-stream/deployments/d1111111-1111-4111-8111-111111111111`;
  const errors = Array.from({ length: 10 }, (_, index) => ({ code: 12000 + index, message: 'synthetic secret' }));
  errors.unshift(null, { code: 'not a number', message: 'synthetic secret' });
  for (const [target, status] of [['version', 200], ['version', 409], ['deployment', 409]]) {
    const api = cloudflare('synthetic-token', async () => Response.json({ success: false, errors }, { status }));
    await assert.rejects(api(target === 'version' ? path : deployment, 'DELETE'), error => {
      assert.ok(error instanceof WorkerVersionRetirementError);
      assert.equal(error.target, target);
      assert.equal(error.status, status);
      assert.deepEqual(error.codes, errors.slice(2, 10).map(row => row.code));
      assert.doesNotMatch(JSON.stringify(error), /synthetic secret/);
      return true;
    });
  }
  const unavailable = cloudflare('synthetic-token', async () => new Response('unusable body', { status: 502 }));
  await assert.rejects(unavailable(path, 'DELETE'), { status: 502, codes: [] });
  await assert.rejects(unavailable(path, 'GET'), /Cloudflare refused with HTTP 502/);
  await assert.rejects(unavailable(deployment.replace('nntune-stream', 'other'), 'DELETE'), /Cloudflare refused with HTTP 502/);
});

test('production Hyperdrive requires a dedicated, cache-disabled launch database', async () => {
  const account = 'a'.repeat(32);
  const hyperdrive = 'b'.repeat(32);
  const host = 'nntune.postgres.psdb.cloud';
  const user = 'runtime.aaaaaaaaaa';
  const pins = { account, hyperdrive, host, user };
  const ca = 'c1111111-1111-1111-1111-111111111111';
  const env = { PRODUCTION_DB_CA_CERTIFICATE_ID: ca };
  const expected = {
    id: hyperdrive,
    origin: { database: 'nntunev2_production', scheme: 'postgres', host, port: 5432, user },
    caching: { disabled: true },
    mtls: { sslmode: 'verify-full', ca_certificate_id: ca },
  };
  const read = result => async path => {
    assert.equal(path, `/accounts/${account}/hyperdrive/configs/${hyperdrive}`);
    return { result };
  };

  await checkHyperdrive(read(expected), pins, env);
  for (const result of [
    { ...expected, origin: { ...expected.origin, database: 'postgres' } },
    { ...expected, caching: { disabled: false } },
  ]) {
    await assert.rejects(checkHyperdrive(read(result), pins, env), /Hyperdrive database/);
  }
  await assert.rejects(checkHyperdrive(read(expected), pins, { ...env, HYPERDRIVE_ID_STAGING: hyperdrive }),
    /Hyperdrive database/);
  for (const mtls of [undefined, { sslmode: 'require' }, { ...expected.mtls, ca_certificate_id: hyperdrive },
    { ...expected.mtls, mtls_certificate_id: ca }]) {
    await assert.rejects(checkHyperdrive(read({ ...expected, mtls }), pins, env), /Hyperdrive TLS policy/);
  }
  await assert.rejects(checkHyperdrive(read(expected), pins, {}), /Hyperdrive CA pin/);
});

test('production Hyperdrive verifies the CA and sends the pinned TLS policy before binding', async () => {
  const account = 'a'.repeat(32);
  const hyperdrive = 'b'.repeat(32);
  const ca = 'c1111111-1111-1111-1111-111111111111';
  const host = 'nntune.postgres.psdb.cloud';
  const user = 'runtime.aaaaaaaaaa';
  const password = 'synthetic-password';
  const env = { PRODUCTION_DB_CA_CERTIFICATE_ID: ca, PRODUCTION_DB_RUNTIME_PASSWORD: password };
  const certificates = rootCertificates.find(pem => new X509Certificate(pem).fingerprint256 ===
    '96:BC:EC:06:26:49:76:F3:74:60:77:9A:CF:28:C5:A7:CF:E8:A3:C0:AA:E1:1A:8F:FC:EE:05:C0:BD:DF:08:C6');
  assert.ok(certificates);
  const configPath = `/accounts/${account}/hyperdrive/configs`;
  const certPath = `/accounts/${account}/mtls_certificates/${ca}`;
  const create = {
    name: 'nntune-app-production', caching: { disabled: true },
    origin: { database: 'nntunev2_production', scheme: 'postgres', host, port: 5432, user, password },
    mtls: { sslmode: 'verify-full', ca_certificate_id: ca },
  };
  const { password: omitted, ...origin } = create.origin;
  assert.equal(omitted, password);
  const stored = { ...create, origin, id: hyperdrive };
  function provider({ pem = certificates, associations = [{ service: 'hyperdrive', status: 'active' }],
    existing, result = stored } = {}) {
    const writes = [];
    return { writes, api: async (path, method, body) => {
      if (path === certPath) return { result: { id: ca, ca: true, certificates: pem } };
      if (path === certPath + '/associations') return { result: associations };
      if (path === configPath + '?per_page=50&page=1') return { result: existing ? [stored] : [] };
      if (path === configPath + '/' + hyperdrive) return { result };
      assert.equal(path, configPath);
      assert.equal(method, 'POST');
      writes.push(body);
      return { result: { id: hyperdrive } };
    } };
  }
  const success = provider();
  assert.equal(await provisionHyperdrive(success.api, { account, host, user }, env), hyperdrive);
  assert.deepEqual(success.writes, [create]);
  const repeat = provider({ existing: true });
  assert.equal(await provisionHyperdrive(repeat.api, { account, host, user }, env), hyperdrive);
  assert.deepEqual(repeat.writes, []);

  for (const [fixture, error] of [
    [{ pem: rootCertificates.find(pem => pem !== certificates) }, /fingerprint differs/],
    [{ pem: certificates + '\n' + certificates }, /single CA certificate/],
    [{ associations: [] }, /association is not active/],
    [{ associations: [{ service: 'hyperdrive', status: 'pending_deletion' }] }, /association is not active/],
    [{ existing: true, result: { ...stored, mtls: { sslmode: 'require' } } }, /TLS policy differs/],
  ]) {
    const refusal = provider(fixture);
    await assert.rejects(provisionHyperdrive(refusal.api, { account, host, user }, env), error);
    assert.deepEqual(refusal.writes, []);
  }
});
