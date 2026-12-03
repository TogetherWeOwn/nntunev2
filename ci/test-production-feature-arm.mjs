import assert from 'node:assert/strict';
import { test } from 'node:test';
import { checkFeatureApi, featureArm, smokeApex } from './production-feature-arm.mjs';

const account = 'a'.repeat(32);
const app = 'b'.repeat(32);
const auth = 'c'.repeat(32);
const writer = 'd'.repeat(32);
const ca = 'c1111111-1111-1111-1111-111111111111';
const host = 'nntune.postgres.psdb.cloud';
const sha = 'e'.repeat(40);
const version = '11111111-1111-4111-8111-111111111111';
const env = {
  CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, PRODUCTION_API_HYPERDRIVE_ID: app, PRODUCTION_DB_HOST: host,
  PRODUCTION_DB_CA_CERTIFICATE_ID: ca,
  PRODUCTION_PROGRAMMATIC_INGEST_AUTH_DB_ID: auth, PRODUCTION_PROGRAMMATIC_INGEST_WRITER_DB_ID: writer,
  PRODUCTION_PROGRAMMATIC_INGEST_AUTH_LOGIN: 'nntune_ingest_session_auth_production.aaaaaaaaaa',
  PRODUCTION_PROGRAMMATIC_INGEST_WRITER_LOGIN: 'nntune_ingest_session_writer_production.aaaaaaaaaa',
};
const base = [
  { name: 'BUILD_SHA', type: 'plain_text', text: sha },
  { name: 'RP_ID', type: 'plain_text', text: 'nntune.com' },
  { name: 'RP_ORIGIN', type: 'plain_text', text: 'https://nntune.com' },
  { name: 'HYPERDRIVE', type: 'hyperdrive', id: app },
  { name: 'HYPERDRIVE_CACHING_DISABLED', type: 'plain_text', text: '1' },
];
const armed = [
  ...base,
  { name: 'PROGRAMMATIC_INGEST_AUTH_DB', type: 'hyperdrive', id: auth },
  { name: 'PROGRAMMATIC_INGEST_WRITER_DB', type: 'hyperdrive', id: writer },
  { name: 'PROGRAMMATIC_INGEST_PRODUCTION_ENABLED', type: 'plain_text', text: 'true' },
  { name: 'PROGRAMMATIC_INGEST_S3_BUCKET', type: 'plain_text', text: 'nntune-prod' },
  { name: 'PROGRAMMATIC_INGEST_S3_ORIGIN', type: 'plain_text', text: 'https://s3.kofra.app' },
  ...['PROGRAMMATIC_INGEST_POLICY', 'PROGRAMMATIC_INGEST_MEDIA_ROOT', 'PROGRAMMATIC_INGEST_DATABASE_OID',
    'NATIVE_REST_PEPPER_BASE64', 'NATIVE_REST_PEPPER_VERSION', 'KOFRA_S3_RW_ACCESS_KEY_ID',
    'KOFRA_S3_RW_SECRET_ACCESS_KEY'].map(name => ({ name, type: 'secret_text' })),
];

function provider(bindings) {
  const script = `/accounts/${account}/workers/scripts/nntune-api`;
  return async (path) => {
    if (path === script + '/deployments') {
      return { result: { deployments: [{ id: version, strategy: 'percentage',
        versions: [{ version_id: version, percentage: 100 }] }] } };
    }
    if (path === script + '/subdomain') return { result: { enabled: false, previews_enabled: false } };
    if (path === script + '/versions/' + version) return { result: { id: version, resources: { bindings } } };
    if (path === script + '/settings') return { result: { observability: { redact_query_string: true } } };
    const config = path.match(/\/hyperdrive\/configs\/([0-9a-f]{32})$/)?.[1];
    if (config) {
      const user = config === auth ? env.PRODUCTION_PROGRAMMATIC_INGEST_AUTH_LOGIN
        : env.PRODUCTION_PROGRAMMATIC_INGEST_WRITER_LOGIN;
      return { result: { id: config, caching: { disabled: true }, mtls: { sslmode: 'verify-full', ca_certificate_id: ca },
        origin: { database: 'nntunev2_production', scheme: 'postgres', host, port: 5432, user } } };
    }
    throw new Error('unexpected ' + path);
  };
}

test('arm readback requires both production ingest bindings, the arm and every ingest secret', async () => {
  assert.equal((await checkFeatureApi(provider(armed), env, true)).version, version);
  await assert.rejects(checkFeatureApi(provider(base), env, true), /ingest database binding/);
  for (const drop of ['PROGRAMMATIC_INGEST_POLICY', 'KOFRA_S3_RW_SECRET_ACCESS_KEY', 'PROGRAMMATIC_INGEST_S3_BUCKET']) {
    await assert.rejects(checkFeatureApi(provider(armed.filter(row => row.name !== drop)), env, true), /arm differs/);
  }
  const swapped = armed.map(row => row.name === 'PROGRAMMATIC_INGEST_AUTH_DB' ? { ...row, id: writer } : row);
  await assert.rejects(checkFeatureApi(provider(swapped), env, true), /ingest database binding/);
  await assert.rejects(checkFeatureApi(provider([...armed, { name: 'INGEST_STAGING_ENABLED', text: 'true' }]), env, true),
    /base bindings/);
  await assert.rejects(checkFeatureApi(provider(armed), { ...env, DEPLOY_SHA: 'f'.repeat(40) }, true), /base bindings/);
  await assert.rejects(checkFeatureApi(provider(armed), {
    ...env, PRODUCTION_PROGRAMMATIC_INGEST_AUTH_LOGIN: 'nntune_ingest_session_auth.aaaaaaaaaa' }, true), /login differs/);
});

test('off readback refuses any remaining ingest arm or binding', async () => {
  await checkFeatureApi(provider(base), env, false);
  await assert.rejects(checkFeatureApi(provider(armed), env, false), /not disarmed/);
  const binding = [...base, { name: 'PROGRAMMATIC_INGEST_WRITER_DB', type: 'hyperdrive', id: writer }];
  await assert.rejects(checkFeatureApi(provider(binding), env, false), /not disarmed/);
});

test('every mode needs the accepted SHA, phase, first attempt and production zone', async () => {
  const zone = '9'.repeat(32);
  const accepted = { ...env, PRODUCTION_ZONE_ID: zone, ACCEPTED_SHA: sha, ACCEPTED_MODE: 'api-arm', PHASE: 'api-arm',
    GITHUB_RUN_ATTEMPT: '1' };
  const api = async (path) => {
    if (path === '/zones/' + zone) {
      return { result: { id: zone, name: 'nntune.com', account: { id: account }, status: 'active' } };
    }
    return provider(armed)(path);
  };
  assert.equal((await featureArm('readback:arm', accepted, { api })).version, version);
  for (const change of [{ ACCEPTED_SHA: 'f'.repeat(40) }, { ACCEPTED_MODE: 'api-disarm' }, { GITHUB_RUN_ATTEMPT: '2' }]) {
    await assert.rejects(featureArm('readback:arm', { ...accepted, ...change }, { api }), /accepted candidate/);
  }
  await assert.rejects(featureArm('deploy:arm', accepted, { api }), /Unsupported feature mode/);
});

test('armed apex smoke needs anonymous denial, the exact build, 401 without a bearer and 403 outside the policy',
  async (t) => {
    const access = { PRODUCTION_ACCESS_CLIENT_ID: 'a'.repeat(32) + '.access', PRODUCTION_ACCESS_CLIENT_SECRET: 'b'.repeat(64),
      DEPLOY_SHA: sha, PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER: 'ntk_' + 'K'.repeat(43) };
    t.mock.method(globalThis, 'fetch', async () => new Response(null, { status: 302,
      headers: { location: 'https://team.cloudflareaccess.com/cdn-cgi/access/login/nntune.com' } }));
    const now = async () => {};
    const json = (status, body) => new Response(JSON.stringify(body), { status });
    const apex = (scoped, lookup = json(404, { error: 'not_found' })) => async (url, init) => {
      if (url.endsWith('/healthz')) return json(200, { ok: true, build_sha: sha });
      if (!init.headers.authorization) return json(401, { error: 'unauthenticated' });
      return init.method === 'GET' ? lookup : scoped;
    };
    await smokeApex(access, true, apex(json(403, { error: 'forbidden' })), now);
    for (const [state, request] of [[true, apex(json(201, {}))], [false, apex(json(403, { error: 'forbidden' }))],
      // An early scope denial answers 403 before the writer lookup and must fail the smoke.
      [true, apex(json(403, { error: 'forbidden' }), json(403, { error: 'forbidden' }))],
      [true, apex(json(403, { error: 'forbidden' }), json(503, { error: 'unavailable' }))]]) {
      await assert.rejects(smokeApex(access, state, request, now), /apex smoke failed/);
    }
    await assert.rejects(smokeApex({ ...access, PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER: '' }, true,
      apex(json(403, { error: 'forbidden' })), now), /apex smoke failed/);
  });
