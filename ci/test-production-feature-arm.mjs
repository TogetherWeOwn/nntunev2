import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { X509Certificate } from 'node:crypto';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { rootCertificates } from 'node:tls';
import { test } from 'node:test';
import {
  checkFeatureApi, checkFeatureStream, checkMusicBrainzHyperdrive, checkStreamDomain, featureArm, routeCoversPlay, ingestConnectionPlan, poolFitsRole, provisionIngestHyperdrives,
  setArtworkRoute, smokeApex,
} from './production-feature-arm.mjs';

const account = 'a'.repeat(32);
const app = 'b'.repeat(32);
const auth = 'c'.repeat(32);
const writer = 'd'.repeat(32);
const ca = 'c1111111-1111-1111-1111-111111111111';
const host = 'nntune.postgres.psdb.cloud';
const sha = 'e'.repeat(40);
const version = '11111111-1111-4111-8111-111111111111';
const streamVersion = '22222222-2222-4222-8222-222222222222';
const pins = { ENVIRONMENT: '00000000-0000-4000-8000-000000000001', LIBRARY: '00000000-0000-4000-8000-000000000002',
  S3_CONFIGURATION: '00000000-0000-4000-8000-000000000003', ROOT_VERSION: '00000000-0000-4000-8000-000000000004' };
const playbackEnv = { PRIVATE_PLAYBACK_PRODUCTION_ENABLED: 'true', KOFRA_S3_REGION: 'us-east-1',
  ...Object.fromEntries(Object.entries(pins).map(([name, value]) => [`PRIVATE_PLAYBACK_PRODUCTION_${name}`, value])) };
const plain = (name, text) => ({ name, type: 'plain_text', text });
const secret = name => ({ name, type: 'secret_text' });
const custody = ['PRIVATE_PLAYBACK_ROOT_KEY', 'PRIVATE_PLAYBACK_CUSTODY_SECRET', 'PLAY_GRANT_SECRET',
  'METER_SINK_SECRET'].map(secret);
const streamOff = [plain('BUILD_SHA', 'e'.repeat(40)), plain('ENVIRONMENT', 'production'),
  { name: 'API', type: 'service', service: 'nntune-api' },
  { name: 'NNTP_POOL', type: 'durable_object_namespace', class_name: 'NntpPool' },
  plain('PRIVATE_PLAYBACK_ENABLED', 'false')];
const streamArmed = [...streamOff.filter(row => row.name !== 'PRIVATE_PLAYBACK_ENABLED'),
  plain('PRIVATE_PLAYBACK_ENABLED', 'true'), plain('PRIVATE_PLAYBACK_S3_BUCKET', 'nntune-prod'),
  plain('PRIVATE_PLAYBACK_S3_ENDPOINT', 'https://s3.kofra.app'), plain('PRIVATE_PLAYBACK_S3_REGION', 'us-east-1'),
  plain('PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS', 'true'), plain('PRIVATE_PLAYBACK_S3_CONFIGURATION', pins.S3_CONFIGURATION),
  plain('PRIVATE_PLAYBACK_ROOT_VERSION', pins.ROOT_VERSION), plain('PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT', 'f'.repeat(64)),
  secret('PRIVATE_PLAYBACK_S3_ENV_ACCESS_KEY_ID'), secret('PRIVATE_PLAYBACK_S3_ENV_SECRET_ACCESS_KEY'), ...custody];
const env = {
  CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, PRODUCTION_API_HYPERDRIVE_ID: app, PRODUCTION_DB_HOST: host,
  PRODUCTION_DB_CA_CERTIFICATE_ID: ca,
  PRODUCTION_PROGRAMMATIC_INGEST_AUTH_DB_ID: auth, PRODUCTION_PROGRAMMATIC_INGEST_WRITER_DB_ID: writer,
  PRODUCTION_PROGRAMMATIC_INGEST_AUTH_LOGIN: 'nntune_ingest_session_auth_production.aaaaaaaaaa',
  PRODUCTION_PROGRAMMATIC_INGEST_WRITER_LOGIN: 'nntune_ingest_session_writer_production.aaaaaaaaaa',
  PRODUCTION_DB_RUNTIME_LOGIN: 'nntune_runtime_production.aaaaaaaaaa',
};
// The pinned PlanetScale CA ships in Node's root store, so the real CA check runs against it.
const planetscaleCa = rootCertificates.find(pem => new X509Certificate(pem).fingerprint256 ===
  '96:BC:EC:06:26:49:76:F3:74:60:77:9A:CF:28:C5:A7:CF:E8:A3:C0:AA:E1:1A:8F:FC:EE:05:C0:BD:DF:08:C6');

const base = [
  { name: 'BUILD_SHA', type: 'plain_text', text: sha },
  { name: 'RP_ID', type: 'plain_text', text: 'nntune.com' },
  { name: 'RP_ORIGIN', type: 'plain_text', text: 'https://nntune.com' },
  { name: 'HYPERDRIVE', type: 'hyperdrive', id: app },
  { name: 'HYPERDRIVE_CACHING_DISABLED', type: 'plain_text', text: '1' },
  { name: 'PRIVATE_PLAYBACK_ENABLED', type: 'plain_text', text: 'false' },
  { name: 'SUBSONIC_REST_ENABLED', type: 'plain_text', text: '0' },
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

test('MusicBrainz rejects foreign origins, stale pool caps and retired bindings', async () => {
  const mirror = 'f'.repeat(32);
  const database = 'postgres';
  const originHost = 'mirror.postgres.psdb.cloud';
  const branch = 'bbbbbbbbbb';
  const login = `nntune_mb_production_reader.${branch}`;
  const pins = { ...env, PRODUCTION_MB_HYPERDRIVE_ID: mirror, PRODUCTION_MB_DB_HOST: originHost,
    PRODUCTION_MB_DB_LOGIN: login, PRODUCTION_MB_BRANCH_ID: branch, PRODUCTION_MB_DB_NAME: database,
    PRODUCTION_MB_HYPERDRIVE_ORIGIN_CONNECTION_LIMIT: '5' };
  const config = { id: mirror, origin_connection_limit: 5, caching: { disabled: true },
    origin: { database, host: originHost, user: login, port: 5432, scheme: 'postgres' },
    mtls: { sslmode: 'verify-full', ca_certificate_id: ca } };
  const mirrorProvider = binding => async (request, method) => {
    assert.equal(method, undefined);
    assert.equal(request, `/accounts/${account}/hyperdrive/configs/${mirror}`);
    return { result: binding };
  };
  await checkMusicBrainzHyperdrive(mirrorProvider(config), pins);
  for (const binding of [{ ...config, origin_connection_limit: 6 }, { ...config, caching: { disabled: false } },
    { ...config, origin: { ...config.origin, user: `pscale_api_other456.${branch}` } },
    { ...config, mtls: { ...config.mtls, sslmode: 'require' } }]) {
    await assert.rejects(checkMusicBrainzHyperdrive(mirrorProvider(binding), pins), /Hyperdrive|MusicBrainz/);
  }
  for (const id of [app, auth, writer, 'f446a99b2ae147549049d6d02298eb48', '1c6460d5112448888031973c87f671bc']) {
    await assert.rejects(checkMusicBrainzHyperdrive(mirrorProvider(config), { ...pins, PRODUCTION_MB_HYPERDRIVE_ID: id }),
      /reader pins/);
  }
  for (const login of ['postgres.bbbbbbbbbb', env.PRODUCTION_DB_RUNTIME_LOGIN,
    env.PRODUCTION_PROGRAMMATIC_INGEST_AUTH_LOGIN, env.PRODUCTION_PROGRAMMATIC_INGEST_WRITER_LOGIN,
    'pscale_api_reader123.bbbbbbbbbb', 'nntune_mb_production_reader.cccccccccc']) {
    await assert.rejects(checkMusicBrainzHyperdrive(mirrorProvider(config), { ...pins, PRODUCTION_MB_DB_LOGIN: login }),
      /reader pins/);
  }
  await assert.rejects(checkMusicBrainzHyperdrive(mirrorProvider(config), {
    ...pins, PRODUCTION_MB_BRANCH_ID: 'aaaaaaaaaa', PRODUCTION_MB_DB_LOGIN: 'nntune_mb_production_reader.aaaaaaaaaa',
  }), /reader pins/);
  await assert.rejects(checkMusicBrainzHyperdrive(mirrorProvider({ ...config, origin_connection_limit: 60 }),
    { ...pins, PRODUCTION_MB_HYPERDRIVE_ORIGIN_CONNECTION_LIMIT: '60' }), /pool differs/);
  const mirrorPath = `/accounts/${account}/hyperdrive/configs/${mirror}`;
  const fixture = provider([...base, { name: 'MB_DB', type: 'hyperdrive', id: mirror }]);
  let liveConfig = config;
  let verified = false;
  const api = async (path, method, body) => {
    if (path === '/zones/' + streamZone) return { result: { id: streamZone, account: { id: account },
      name: 'nntune.com', status: 'active' } };
    if (path !== mirrorPath) return fixture(path, method, body);
    verified = true;
    return mirrorProvider(liveConfig)(path, method);
  };
  const phase = { ...pins, PRODUCTION_ZONE_ID: streamZone, ACCEPTED_SHA: sha,
    ACCEPTED_MODE: 'api-disarm', PHASE: 'api-disarm', GITHUB_RUN_ATTEMPT: '1' };
  await featureArm('verify:off', phase, { api });
  assert.equal(verified, true);
  verified = false;
  await featureArm('api-mb-readback', phase, { api });
  assert.equal(verified, true);
  liveConfig = { ...config, origin_connection_limit: 60 };
  await assert.rejects(featureArm('api-mb-readback', phase, { api }), /pool differs/);
});

const streamDomain = { hostname: 'stream.nntune.com', service: 'nntune-stream', environment: 'production',
  enabled: true, zone_id: '9'.repeat(32), zone_name: 'nntune.com' };
let domains = [streamDomain];
const streamZone = '9'.repeat(32);
const apexRoutes = [{ pattern: 'nntune.com/*', script: 'nntune-web' }, { pattern: 'nntune.com/v1/*', script: 'nntune-api' }];
let routes = apexRoutes;

const artworkMirror = 'f'.repeat(32);
const mbWorkerBindings = [plain('BUILD_SHA', sha), plain('ENVIRONMENT', 'production'), plain('ART_ENABLED', '1'),
  { name: 'MB_DB', id: artworkMirror, type: 'hyperdrive' },
  { name: 'MB_CACHE', namespace_id: '9664ceed71464521bb6baae2d9374006', type: 'kv_namespace' },
  { name: 'ART_CACHE', bucket_name: 'nntunev2-art-prod', type: 'r2_bucket' }];

function artworkProvider({ workerBindings = mbWorkerBindings, zoneRoutes = [...apexRoutes], domains = [],
  apiBindings = base, mbAbsent = false } = {}) {
  const mb = `/accounts/${account}/workers/scripts/nntune-mb-production`;
  const zone = `/zones/${streamZone}/workers/routes`;
  const routeId = '7'.repeat(32);
  const calls = [];
  const api = async (path, method, body, allowAbsent) => {
    if (path === '/zones/' + streamZone) return { result: { id: streamZone, account: { id: account },
      name: 'nntune.com', status: 'active' } };
    if (path === `/accounts/${account}/workers/domains?hostname=art.nntune.com`) return { result: domains };
    if (path === `/accounts/${account}/workers/domains?per_page=50&page=1`) return { result: domains };
    if (path === zone + '?per_page=50&page=1' || path === zone && !method) return { result: zoneRoutes };
    if (path === zone && method === 'POST') {
      calls.push({ method, body });
      const route = { ...body, id: routeId };
      zoneRoutes.push(route);
      return { result: route };
    }
    if (path === zone + '/' + routeId && method === 'DELETE') {
      calls.push({ method });
      zoneRoutes.splice(zoneRoutes.findIndex(route => route.id === routeId), 1);
      return { result: { id: routeId } };
    }
    if (path === mb + '/deployments') {
      if (mbAbsent && allowAbsent) return null;
      return { result: { deployments: [{ id: version, strategy: 'percentage',
        versions: [{ version_id: version, percentage: 100 }] }] } };
    }
    if (path === mb + '/subdomain') return { result: { enabled: false, previews_enabled: false } };
    if (path === mb + '/versions/' + version) return { result: { id: version,
      resources: { bindings: workerBindings } } };
    return provider(apiBindings)(path, method, body);
  };
  return { api, calls };
}

test('artwork reconciles only its public path and removes a new route when smoke fails', async () => {
  const artEnv = { ...env, PRODUCTION_ZONE_ID: streamZone, ART_PRODUCTION_ENABLED: 'true',
    PRODUCTION_MB_HYPERDRIVE_ID: artworkMirror, PRODUCTION_MB_WORKER_SHA: sha };
  const apiBindings = [...base, mbWorkerBindings[3], plain('ART_ENABLED', '1'),
    plain('ART_PUBLIC_ORIGIN', 'https://art.nntune.com'),
    { name: 'ART_MB', type: 'service', service: 'nntune-mb-production' }];
  const fixture = artworkProvider({ apiBindings });
  const smoke = async (url, options) => {
    assert.equal(url, 'https://art.nntune.com/v1/art/placeholder');
    assert.equal(options.method, 'HEAD');
    return new Response(null, { headers: { 'content-type': 'image/png' } });
  };
  await setArtworkRoute(fixture.api, artEnv, true, smoke);
  await setArtworkRoute(fixture.api, artEnv, true, smoke);
  assert.deepEqual(fixture.calls, [{ method: 'POST', body: { pattern: 'art.nntune.com/v1/art/*', script: 'nntune-api' } }]);
  await setArtworkRoute(fixture.api, artEnv, false);
  assert.equal(fixture.calls.at(-1).method, 'DELETE');
  const bad = artworkProvider({ apiBindings });
  await assert.rejects(setArtworkRoute(bad.api, artEnv, true, async () => new Response(null, { status: 404 }),
    async () => {}), /smoke failed/);
  assert.deepEqual(bad.calls.map(call => call.method), ['POST', 'DELETE']);
  for (const failure of ['lost POST response', 'missing route ID', 'failed inventory']) {
    const retry = artworkProvider({ apiBindings });
    const api = async (path, method, ...rest) => {
      if (failure === 'failed inventory' && retry.calls.at(-1)?.method === 'POST' && path.includes('?per_page=')) {
        throw new Error(failure);
      }
      const result = await retry.api(path, method, ...rest);
      if (method === 'POST' && failure === 'lost POST response') throw new Error(failure);
      if (method === 'POST' && failure === 'missing route ID') return { result: {} };
      return result;
    };
    await assert.rejects(setArtworkRoute(api, artEnv, true, smoke),
      failure === 'missing route ID' ? /creation was not confirmed/ : new RegExp(failure));
    assert.deepEqual(retry.calls.map(call => call.method), ['POST', 'DELETE'], failure);
  }
  const collision = artworkProvider({ apiBindings, zoneRoutes: [{ pattern: 'art.nntune.com/v1/*', script: 'nntune-web' }] });
  await assert.rejects(setArtworkRoute(collision.api, artEnv, true, smoke), /conflicts/);
  assert.equal(collision.calls.length, 0);
  const mapped = artworkProvider({ apiBindings, domains: [{ hostname: 'art.nntune.com' }] });
  await assert.rejects(setArtworkRoute(mapped.api, artEnv, true, smoke), /already maps to a Worker/);
  assert.equal(mapped.calls.length, 0);
  await assert.rejects(setArtworkRoute(fixture.api, { ...artEnv, PRODUCTION_ART_PUBLIC_ORIGIN: 'https://nntune.com' },
    true), /Invalid production artwork origin/);
});

test('artwork Stream fallback validates the serving origin and preserves playback', async () => {
  const origin = 'https://stream.nntune.com';
  const artEnv = { ...env, PRODUCTION_ZONE_ID: streamZone, ART_PRODUCTION_ENABLED: 'true',
    PRODUCTION_ART_PUBLIC_ORIGIN: origin, PRODUCTION_MB_HYPERDRIVE_ID: artworkMirror, PRODUCTION_MB_WORKER_SHA: sha };
  const apiBindings = [...base, mbWorkerBindings[3], plain('ART_ENABLED', '1'), plain('ART_PUBLIC_ORIGIN', origin),
    { name: 'ART_MB', type: 'service', service: 'nntune-mb-production' }];
  const zoneRoutes = [...apexRoutes];
  const fixture = artworkProvider({ apiBindings, zoneRoutes });
  await setArtworkRoute(fixture.api, artEnv, true, async (url) => {
    assert.equal(url, origin + '/v1/art/placeholder');
    return new Response(null, { headers: { 'content-type': 'image/png' } });
  });
  assert.deepEqual(fixture.calls, [{ method: 'POST', body: { pattern: 'stream.nntune.com/v1/art/*', script: 'nntune-api' } }]);
  await setArtworkRoute(fixture.api, { ...artEnv, PRODUCTION_ART_PUBLIC_ORIGIN: 'https://art.nntune.com' }, false);
  assert.deepEqual(zoneRoutes, apexRoutes);
});

test('armed API readback requires the approved artwork binding and origin', async () => {
  const origin = 'https://stream.nntune.com';
  const phase = { ...env, PRODUCTION_ZONE_ID: streamZone, ACCEPTED_SHA: sha,
    ACCEPTED_MODE: 'api-arm', PHASE: 'api-arm', GITHUB_RUN_ATTEMPT: '1',
    ART_PRODUCTION_ENABLED: 'true', PRODUCTION_ART_PUBLIC_ORIGIN: origin, PRODUCTION_MB_HYPERDRIVE_ID: artworkMirror };
  const apiBindings = [...armed, mbWorkerBindings[3], plain('ART_ENABLED', '1'), plain('ART_PUBLIC_ORIGIN', origin)];
  const artwork = { name: 'ART_MB', type: 'service', service: 'nntune-mb-production' };
  const readback = bindings => featureArm('readback:arm', phase, artworkProvider({ apiBindings: bindings }));
  assert.equal((await readback([...apiBindings, artwork])).version, version);
  await assert.rejects(readback(apiBindings), /artwork state differs/);
  const wrongOrigin = apiBindings.map(row => row.name === 'ART_PUBLIC_ORIGIN'
    ? plain(row.name, 'https://art.nntune.com') : row);
  await assert.rejects(readback([...wrongOrigin, artwork]), /artwork state differs/);
});

test('API predeploy verification refuses an unapproved artwork Worker build', async () => {
  const branch = 'bbbbbbbbbb';
  const host = 'mirror.postgres.psdb.cloud';
  const user = `nntune_mb_production_reader.${branch}`;
  const phase = { ...env, PRODUCTION_ZONE_ID: streamZone, ACCEPTED_SHA: sha,
    ACCEPTED_MODE: 'api-arm', PHASE: 'api-arm', GITHUB_RUN_ATTEMPT: '1', ART_PRODUCTION_ENABLED: 'true',
    PRODUCTION_ART_PUBLIC_ORIGIN: 'https://stream.nntune.com', PRODUCTION_MB_HYPERDRIVE_ID: artworkMirror,
    PRODUCTION_MB_DB_HOST: host, PRODUCTION_MB_DB_LOGIN: user, PRODUCTION_MB_BRANCH_ID: branch,
    PRODUCTION_MB_DB_NAME: 'postgres', PRODUCTION_MB_HYPERDRIVE_ORIGIN_CONNECTION_LIMIT: '5' };
  const fixture = artworkProvider();
  const api = async (path, method, body, allowAbsent) => {
    if (path === `/accounts/${account}/hyperdrive/configs/${artworkMirror}`) {
      return { result: { id: artworkMirror, origin_connection_limit: 5, caching: { disabled: true },
        origin: { database: 'postgres', host, user, port: 5432, scheme: 'postgres' },
        mtls: { sslmode: 'verify-full', ca_certificate_id: ca } } };
    }
    return fixture.api(path, method, body, allowAbsent);
  };
  await assert.rejects(featureArm('verify:arm', phase, { api }), /MusicBrainz build pin is missing/);
  await assert.rejects(featureArm('verify:arm', { ...phase, PRODUCTION_MB_WORKER_SHA: '9'.repeat(40) }, { api }),
    /MusicBrainz version or bindings differ/);
  await featureArm('verify:arm', { ...phase, PRODUCTION_MB_WORKER_SHA: sha }, { api });
  await featureArm('verify:arm', { ...phase, PRODUCTION_MB_WORKER_SHA: sha,
    PRODUCTION_ART_PUBLIC_ORIGIN: 'https://art.nntune.com' }, { api: (path, ...args) => {
    assert.ok(!path.includes('workers/domains?hostname=stream.nntune.com'));
    return api(path, ...args);
  } });
});

// `pool` is one live cap for every config, or a map from config ID to cap. `existing` lists configs by name.
function provider(bindings, streamBindings = streamOff, pool = 5, existing = []) {
  const script = `/accounts/${account}/workers/scripts/nntune-api`;
  const streamScript = `/accounts/${account}/workers/scripts/nntune-stream`;
  const certPath = `/accounts/${account}/mtls_certificates/${ca}`;
  const configs = `/accounts/${account}/hyperdrive/configs`;
  const writes = [];
  const api = async (path, method, body) => {
    if (path === `/accounts/${account}/workers/domains?hostname=stream.nntune.com`) return { result: domains };
    if (path === `/zones/${streamZone}/workers/routes`) return { result: routes };
    if (path === certPath) return { result: { id: ca, ca: true, certificates: planetscaleCa } };
    if (path === certPath + '/associations') return { result: [{ service: 'hyperdrive', status: 'active' }] };
    if (path === configs + '?per_page=50&page=1') return { result: existing };
    if (path === configs && method === 'POST') {
      writes.push(body);
      return { result: { id: body.name.includes('-auth-') ? auth : writer } };
    }
    if (path === streamScript + '/deployments') {
      return { result: { deployments: [{ id: streamVersion, strategy: 'percentage',
        versions: [{ version_id: streamVersion, percentage: 100 }] }] } };
    }
    if (path === streamScript + '/subdomain') return { result: { enabled: false, previews_enabled: false } };
    if (path === streamScript + '/versions/' + streamVersion) {
      return { result: { id: streamVersion, resources: { bindings: streamBindings } } };
    }
    if (path === script + '/deployments') {
      return { result: { deployments: [{ id: version, strategy: 'percentage',
        versions: [{ version_id: version, percentage: 100 }] }] } };
    }
    if (path === script + '/subdomain') return { result: { enabled: false, previews_enabled: false } };
    if (path === script + '/versions/' + version) return { result: { id: version, resources: { bindings } } };
    if (path === script + '/settings') return { result: { observability: { redact_query_string: true } } };
    if (path === script + '/schedules') return { result: { schedules: [] } };
    const config = path.match(/\/hyperdrive\/configs\/([0-9a-f]{32})$/)?.[1];
    if (config) {
      const user = { [auth]: env.PRODUCTION_PROGRAMMATIC_INGEST_AUTH_LOGIN, [app]: env.PRODUCTION_DB_RUNTIME_LOGIN }[config] ??
        env.PRODUCTION_PROGRAMMATIC_INGEST_WRITER_LOGIN;
      return { result: { id: config, caching: { disabled: true }, mtls: { sslmode: 'verify-full', ca_certificate_id: ca },
        origin_connection_limit: pool && typeof pool === 'object' ? pool[config] : pool, origin: { database: 'nntunev2_production', scheme: 'postgres', host, port: 5432, user } } };
    }
    throw new Error('unexpected ' + path);
  };
  return Object.assign(api, { writes });
}

test('MusicBrainz readback and recoverable prior require a private worker', async () => {
  const name = 'nntune-mb-production';
  const mirror = 'f'.repeat(32);
  const baseMb = [plain('BUILD_SHA', sha), plain('ENVIRONMENT', 'production')];
  const armedMb = [...baseMb, plain('ART_ENABLED', '1'), { name: 'MB_DB', id: mirror, type: 'hyperdrive' },
    { name: 'MB_CACHE', namespace_id: '9664ceed71464521bb6baae2d9374006', type: 'kv_namespace' },
    { name: 'ART_CACHE', bucket_name: 'nntunev2-art-prod', type: 'r2_bucket' }];
  const offMb = [...baseMb, plain('MB_STAGING_DISABLED', '1')];
  const mbEnv = { ...env, PRODUCTION_MB_HYPERDRIVE_ID: mirror, PRODUCTION_ZONE_ID: streamZone,
    ACCEPTED_SHA: sha, ACCEPTED_MODE: 'mb-disarm', PHASE: 'mb-disarm', GITHUB_RUN_ATTEMPT: '1' };
  const fixture = ({ worker = armedMb, consumer = [], route = [], domain = [], subdomain = false, absent = false, ingest, mixed = false } = {}) => ({
    api: async (path, method, _, allowAbsent) => {
      if (path === '/zones/' + streamZone) return { result: { id: streamZone, account: { id: account },
        name: 'nntune.com', status: 'active' } };
      if (path.includes('/workers/routes?')) return { result: route };
      if (path.includes('/workers/domains?')) return { result: domain };
      if (path.includes('/nntune-ingest/')) {
        return ingest ? provider(ingest)(path.replace('nntune-ingest', 'nntune-api'), method) : null;
      }
      if (allowAbsent && absent) return null;
      if (mixed && path.endsWith(name + '/deployments')) return { result: { deployments: [{ id: version,
        strategy: 'percentage', versions: [{ version_id: version, percentage: 50 }, { version_id: streamVersion, percentage: 50 }] }] } };
      if (path.endsWith(name + '/subdomain')) return { result: { enabled: subdomain, previews_enabled: false } };
      return path.includes('/' + name + '/') ? provider(worker)(path.replace(name, 'nntune-api'), method)
        : provider(consumer)(path, method);
    } });
  assert.equal((await featureArm('mb-verify:off', mbEnv, fixture({ absent: true }))).version, 'absent');
  assert.equal((await featureArm('mb-verify:off', mbEnv, fixture())).version, version);
  assert.equal((await featureArm('prior-mb', mbEnv, fixture({ mixed: true }))).version, 'mixed');
  await assert.rejects(featureArm('mb-verify:off', mbEnv, fixture({ mixed: true })), /deployment or direct endpoint/);
  await assert.rejects(featureArm('mb-verify:off', mbEnv, fixture({ consumer: [plain('ART_MB', '1')] })), /consumers first/);
  const ingest = [{ name: 'MB_API', type: 'service', service: name }];
  await assert.rejects(featureArm('mb-verify:off', mbEnv, fixture({ ingest })), /consumers first/);
  for (const id of [app, auth, writer, '1c6460d5112448888031973c87f671bc', '1'.repeat(32)]) {
    const worker = [...baseMb, { ...armedMb[3], id }];
    await assert.rejects(featureArm('mb-verify:off', mbEnv, fixture({ worker })), /unapproved Hyperdrive/);
  }
  const snapshot = secret('MB_BACKEND');
  await assert.rejects(featureArm('mb-verify:off', mbEnv, fixture({ worker: [...armedMb, snapshot] })), /snapshot selector/);
  assert.equal((await featureArm('mb-readback:off', mbEnv, fixture({ worker: offMb }))).version, version);
  await assert.rejects(featureArm('mb-readback:off', mbEnv, fixture()), /bindings differ/);
  const deployEnv = { ...mbEnv, ACCEPTED_MODE: 'mb-deploy', PHASE: 'mb-deploy' };
  assert.equal((await featureArm('mb-readback:arm', deployEnv, fixture())).version, version);
  for (const binding of [plain('BUILD_SHA', '0'.repeat(40)), plain('MB_STAGING_DISABLED', '1'), snapshot,
    { ...armedMb[4], namespace_id: 'wrong' }, { ...armedMb[5], bucket_name: 'wrong' }]) {
    const worker = [...armedMb.filter(value => value.name !== binding.name), binding];
    await assert.rejects(featureArm('mb-readback:arm', deployEnv, fixture({ worker })), /bindings differ/);
  }
  for (const exposure of [{ route: [{ script: name }] }, { domain: [{ service: name }] }, { subdomain: true }]) {
    await assert.rejects(featureArm('mb-readback:arm', deployEnv, fixture(exposure)), /publicly routed|direct endpoint/);
  }
});

test('MusicBrainz Worker admission requires the reader configuration and active Hyperdrive CA', async () => {
  const mirror = 'f'.repeat(32);
  const branch = 'bbbbbbbbbb';
  const originHost = 'mirror.postgres.psdb.cloud';
  const login = `nntune_mb_production_reader.${branch}`;
  const phase = { ...env, ACCEPTED_SHA: sha, ACCEPTED_MODE: 'mb-deploy', PHASE: 'mb-deploy', GITHUB_RUN_ATTEMPT: '1',
    PRODUCTION_ZONE_ID: streamZone, PRODUCTION_MB_HYPERDRIVE_ID: mirror, PRODUCTION_MB_DB_HOST: originHost,
    PRODUCTION_MB_DB_LOGIN: login, PRODUCTION_MB_DB_NAME: 'postgres', PRODUCTION_MB_BRANCH_ID: branch,
    PRODUCTION_MB_HYPERDRIVE_ORIGIN_CONNECTION_LIMIT: '5' };
  const config = { id: mirror, origin_connection_limit: 5, caching: { disabled: true },
    origin: { database: 'postgres', host: originHost, user: login, port: 5432, scheme: 'postgres' },
    mtls: { sslmode: 'verify-full', ca_certificate_id: ca } };
  const fixture = ({ cap = 5, caActive = true } = {}) => ({ api: async (path, method, body, allowAbsent) => {
    if (path === '/zones/' + streamZone) return { result: { id: streamZone, account: { id: account },
      name: 'nntune.com', status: 'active' } };
    if (path.includes('/workers/routes?') || path.includes('/workers/domains?')) return { result: [] };
    if (path === `/accounts/${account}/mtls_certificates/${ca}/associations` && !caActive) return { result: [] };
    if (path === `/accounts/${account}/hyperdrive/configs/${mirror}`) {
      return { result: { ...config, origin_connection_limit: cap } };
    }
    if (allowAbsent && path.endsWith('/nntune-mb-production/deployments')) return null;
    return provider(base)(path, method, body);
  } });
  assert.equal((await featureArm('mb-verify:arm', phase, fixture())).version, 'absent');
  await assert.rejects(featureArm('mb-verify:arm', phase, fixture({ caActive: false })), /CA association/);
  await assert.rejects(featureArm('mb-verify:arm', phase, fixture({ cap: 6 })), /pool differs/);
});

test('arm readback accepts an armed Subsonic mount only with its keyring', async () => {
  const on = { ...env, PRODUCTION_SUBSONIC_ENABLED: 'true' };
  const flag = text => armed.map(row => row.name === 'SUBSONIC_REST_ENABLED' ? { ...row, text } : row);
  const keyring = { name: 'SUBSONIC_INDEX_PEPPER', type: 'secret_text' };
  assert.equal((await checkFeatureApi(provider([...flag('1'), keyring]), on, true)).version, version);
  await assert.rejects(checkFeatureApi(provider(flag('1')), on, true), /Subsonic arm differs/);
  await assert.rejects(checkFeatureApi(provider([...flag('1'), keyring]), env, true), /Subsonic arm differs/);
  await assert.rejects(checkFeatureApi(provider(armed.filter(row => row.name !== 'SUBSONIC_REST_ENABLED')), env, true),
    /Subsonic arm differs/);
});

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

test('fulfilment readback requires the scheduled owner queue, credentials and dedicated writer', async () => {
  const fulfilmentDb = 'f'.repeat(32);
  const bindings = [...armed.filter(row => row.name !== 'PRIVATE_PLAYBACK_ENABLED'),
    plain('PRIVATE_PLAYBACK_ENABLED', 'true'), plain('PRIVATE_PLAYBACK_S3_BUCKET', 'nntune-prod'),
    ...Object.entries(pins).map(([name, value]) => plain('PRIVATE_PLAYBACK_' + name, value)),
    plain('PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT', 'f'.repeat(64)),
    { name: 'STREAM', type: 'service', service: 'nntune-stream' }, ...custody, secret('PRIVATE_LISTENING_COHORT'),
    plain('REQUEST_FULFILMENT_ENABLED', '1'), plain('REQUEST_FULFILMENT_SOURCE_AUDIO', '1'),
    { name: 'MB_DB', type: 'hyperdrive', id: '8'.repeat(32) },
    { name: 'REQUEST_FULFILMENT_INGEST_DB', type: 'hyperdrive', id: fulfilmentDb },
    ...['MUSIC_SOURCE_BASE_URL', 'MUSIC_SOURCE_API_KEY', 'MUSIC_SOURCE_CALLBACK', 'REQUEST_FULFILMENT_OWNER_ID',
      'REQUEST_FULFILMENT_INGEST_POLICY', 'REQUEST_FULFILMENT_INGEST_BEARER'].map(secret)];
  const settings = { ...env, ...playbackEnv, REQUEST_FULFILMENT_PRODUCTION_ENABLED: 'true',
    PRODUCTION_REQUEST_FULFILMENT_DB_ID: fulfilmentDb, PRODUCTION_MB_HYPERDRIVE_ID: '8'.repeat(32) };
  const cf = (rows, cron) => (path, ...args) => path.endsWith('/schedules')
    ? { result: { schedules: cron ? [{ cron }] : [] } } : provider(rows, streamArmed)(path, ...args);
  await checkFeatureApi(cf(bindings, '*/5 * * * *'), settings, true);
  await assert.rejects(checkFeatureApi(cf(bindings, '*/10 * * * *'), settings, true), /cron differs/);
  for (const missing of ['MB_DB', 'REQUEST_FULFILMENT_INGEST_DB', 'REQUEST_FULFILMENT_INGEST_BEARER', 'MUSIC_SOURCE_CALLBACK']) {
    await assert.rejects(checkFeatureApi(cf(bindings.filter(row => row.name !== missing), '*/5 * * * *'),
      settings, true), /(?:arm|MusicBrainz binding) differs/);
  }
  const fixture = { ...settings, REQUEST_FULFILMENT_PRODUCTION_ENABLED: 'false', MUSIC_P1_PRODUCTION_FIXTURE_ENABLED: 'true' };
  const fixtureBindings = [
    ...bindings.filter(row => !['REQUEST_FULFILMENT_ENABLED', 'MUSIC_SOURCE_BASE_URL', 'MUSIC_SOURCE_API_KEY',
      'MUSIC_SOURCE_CALLBACK'].includes(row.name)),
    plain('MUSIC_P1_FIXTURE_ENABLED', '1'), secret('MUSIC_P1_FIXTURE_PLAN'),
  ];
  await checkFeatureApi(cf(fixtureBindings), fixture, true);
  await assert.rejects(checkFeatureApi(cf(fixtureBindings.filter(row => row.name !== 'MUSIC_P1_FIXTURE_PLAN')),
    fixture, true), /fixture state differs/);
  await assert.rejects(checkFeatureApi(cf(fixtureBindings, '*/5 * * * *'), fixture, true), /cron differs/);
});

test('each ingest Hyperdrive pool stays below its login connection limit with headroom', async () => {
  // The reviewed plan is the Window 3 rehearsal: role limit 6 over a pool of 5 for both logins.
  assert.deepEqual(ingestConnectionPlan('AUTH'), { pool: 5, role: 6, headroom: 1 });
  assert.deepEqual(ingestConnectionPlan('WRITER'), { pool: 5, role: 6, headroom: 1 });
  assert.ok(poolFitsRole(5, 6, 1));
  for (const [pool, role, headroom] of [[60, 4, 1], [6, 6, 1], [5, 6, 0], [5, -1, 1], [undefined, 6, 1], [5.5, 7, 1],
    [4, 6, 1], [5, 6, true]]) {
    assert.equal(poolFitsRole(pool, role, headroom), false, `${pool}/${role}/${headroom}`);
  }
  const plan = (pool, role) => ({ headroom: 1, logins: { auth: { role_connection_limit: role,
    hyperdrive_origin_connection_limit: pool } } });
  assert.throws(() => ingestConnectionPlan('AUTH', plan(60, 4)), /lacks headroom/);
  assert.throws(() => ingestConnectionPlan('WRITER', plan(5, 6)), /lacks headroom/);
  // Live readback: the default pool of 60, an absent cap, or a pool equal to the role limit is refused.
  for (const pool of [60, null, 6]) {
    await assert.rejects(checkFeatureApi(provider(armed, streamOff, pool), env, true), /pool exceeds/);
  }
  assert.equal((await checkFeatureApi(provider(armed, streamOff, 5), env, true)).version, version);
});

test('ingest-hyperdrive creates both configs with the planned cap and refuses an uncapped existing one', async () => {
  const secrets = { ...env, PRODUCTION_PROGRAMMATIC_INGEST_AUTH_PASSWORD: 'synthetic',
    PRODUCTION_PROGRAMMATIC_INGEST_WRITER_PASSWORD: 'synthetic' };
  const fresh = provider(base);
  assert.deepEqual(await provisionIngestHyperdrives(fresh, { account, host }, secrets),
    { PROGRAMMATIC_INGEST_AUTH_DB: auth, PROGRAMMATIC_INGEST_WRITER_DB: writer });
  assert.deepEqual(fresh.writes.map(body => [body.name, body.origin_connection_limit, body.caching.disabled]),
    [['nntune-ingest-auth-production', 5, true], ['nntune-ingest-writer-production', 5, true]]);
  // A config made earlier without a cap keeps Hyperdrive's default and is refused, not reused.
  for (const pool of [60, null]) {
    const stale = provider(base, streamOff, { [auth]: pool, [writer]: 5 },
      [{ id: auth, name: 'nntune-ingest-auth-production' }]);
    await assert.rejects(provisionIngestHyperdrives(stale, { account, host }, secrets), /pool exceeds/);
    assert.deepEqual(stale.writes, []);
  }
  // A partial rollout: auth exists, the writer is created but reads back over its cap, and the run refuses.
  const authRow = { id: auth, name: 'nntune-ingest-auth-production' };
  const partial = provider(base, streamOff, { [auth]: 5, [writer]: 6 }, [authRow]);
  await assert.rejects(provisionIngestHyperdrives(partial, { account, host }, secrets), /pool exceeds/);
  assert.deepEqual(partial.writes.map(body => body.name), ['nntune-ingest-writer-production']);
  // After the in-place cap repair, a fresh dispatch reuses both IDs and creates nothing.
  const repaired = provider(base, streamOff, 5, [authRow, { id: writer, name: 'nntune-ingest-writer-production' }]);
  assert.deepEqual(await provisionIngestHyperdrives(repaired, { account, host }, secrets),
    { PROGRAMMATIC_INGEST_AUTH_DB: auth, PROGRAMMATIC_INGEST_WRITER_DB: writer });
  assert.deepEqual(repaired.writes, []);
});

test('api-arm preflight refuses an over-cap writer while the auth pool passes', async () => {
  const zone = '9'.repeat(32);
  const accepted = { ...env, PRODUCTION_ZONE_ID: zone, ACCEPTED_SHA: sha, GITHUB_RUN_ATTEMPT: '1',
    ACCEPTED_MODE: 'api-arm', PHASE: 'api-arm' };
  const withZone = inner => async (path, ...rest) => (path === '/zones/' + zone
    ? { result: { id: zone, name: 'nntune.com', account: { id: account }, status: 'active' } } : inner(path, ...rest));
  await featureArm('verify:arm', accepted, { api: withZone(provider(base)) });
  await assert.rejects(featureArm('verify:arm', accepted,
    { api: withZone(provider(base, streamOff, { [app]: 60, [auth]: 5, [writer]: 6 })) }), /pool exceeds/);
});

test('a malformed plan refuses ingest checks with fixed text and leaves disarm and rollback modes working', async () => {
  const root = new URL('..', import.meta.url).pathname;
  const tmp = mkdtempSync(join(tmpdir(), 'feature-arm-plan-'));
  try {
    for (const file of ['ci/production-feature-arm.mjs', 'ci/production-first-launch-provider.mjs',
      'ci/production-maintenance/seed.mjs', 'bin/smoke.mjs']) cpSync(join(root, file), join(tmp, file));
    writeFileSync(join(tmp, 'ci/production-ingest-connection-plan.json'), '{ not json');
    const copy = await import(pathToFileURL(join(tmp, 'ci/production-feature-arm.mjs')).href);
    const zone = '9'.repeat(32);
    const phase = name => ({ ...env, PRODUCTION_ZONE_ID: zone, ACCEPTED_SHA: sha, GITHUB_RUN_ATTEMPT: '1',
      ACCEPTED_MODE: name, PHASE: name });
    const api = async (path, ...rest) => (path === '/zones/' + zone
      ? { result: { id: zone, name: 'nntune.com', account: { id: account }, status: 'active' } }
      : provider(base)(path, ...rest));
    await copy.featureArm('verify:off', phase('api-disarm'), { api });
    assert.equal((await copy.featureArm('prior', phase('api-disarm'), { api })).version, version);
    assert.equal((await copy.featureArm('prior-stream', phase('stream-disarm'), { api })).version, streamVersion);
    await assert.rejects(copy.featureArm('verify:arm', phase('api-arm'), { api }), SyntaxError);
    // At the CLI boundary, an admitted ingest-hyperdrive run reaches the plan through a stubbed Cloudflare. It
    // fails with the fixed diagnostic alone, never the parser's text, and writes nothing.
    const stub = join(tmp, 'fetch-stub.mjs');
    writeFileSync(stub, `import { appendFileSync } from 'node:fs';
const log = process.env.STUB_LOG;
globalThis.fetch = async (url, { method }) => {
  const path = new URL(url).pathname;
  appendFileSync(log, method + ' ' + path + '\\n');
  const result = path.endsWith('/associations') ? [{ service: 'hyperdrive', status: 'active' }]
    : path.includes('/mtls_certificates/') ? { id: process.env.PRODUCTION_DB_CA_CERTIFICATE_ID, ca: true,
      certificates: process.env.STUB_CA_PEM }
    : path.endsWith('/hyperdrive/configs') && method === 'GET' ? []
    : path.startsWith('/client/v4/zones/') ? { id: process.env.PRODUCTION_ZONE_ID, name: 'nntune.com',
      account: { id: process.env.CLOUDFLARE_ACCOUNT_ID }, status: 'active' } : null;
  return new Response(JSON.stringify({ success: result !== null, errors: [], result }),
    { status: result === null ? 500 : 200 });
};
`);
    const log = join(tmp, 'calls');
    writeFileSync(log, '');
    const child = { ...phase('ingest-hyperdrive'), PATH: process.env.PATH, CLOUDFLARE_API_TOKEN: 'synthetic',
      PRODUCTION_DB_CA_CERTIFICATE_ID: ca, PRODUCTION_PROGRAMMATIC_INGEST_AUTH_PASSWORD: 'synthetic',
      PRODUCTION_PROGRAMMATIC_INGEST_WRITER_PASSWORD: 'synthetic', STUB_LOG: log, STUB_CA_PEM: planetscaleCa };
    assert.throws(() => execFileSync(process.execPath,
      ['--import', pathToFileURL(stub).href, join(tmp, 'ci/production-feature-arm.mjs'), 'hyperdrive'],
      { env: child, stdio: 'pipe' }), error => error.status === 1 && error.stdout.length === 0 &&
      error.stderr.toString() ===
      'Feature-arm operation refused. Reconcile protected records and provider audit before retrying.\n');
    const calls = readFileSync(log, 'utf8');
    assert.match(calls, /GET \/client\/v4\/accounts\/a+\/hyperdrive\/configs/);
    assert.doesNotMatch(calls, /POST/);
  } finally {
    rmSync(tmp, { recursive: true });
  }
});

test('off readback refuses any remaining ingest arm or binding', async () => {
  await checkFeatureApi(provider(base), env, false);
  await assert.rejects(checkFeatureApi(provider(armed), env, false), /not disarmed/);
  const binding = [...base, { name: 'PROGRAMMATIC_INGEST_WRITER_DB', type: 'hyperdrive', id: writer }];
  await assert.rejects(checkFeatureApi(provider(binding), env, false), /not disarmed/);
});

test('every mode needs a complete production deploy environment and the matching zone', async () => {
  const zone = '9'.repeat(32);
  const accepted = { ...env, PRODUCTION_ZONE_ID: zone };
  const api = async (path) => {
    if (path === '/zones/' + zone) {
      return { result: { id: zone, name: 'nntune.com', account: { id: account }, status: 'active' } };
    }
    return provider(armed)(path);
  };
  assert.equal((await featureArm('readback:arm', accepted, { api })).version, version);
  for (const change of [{ DEPLOY_SHA: 'not-a-sha' }, { CLOUDFLARE_ACCOUNT_ID: '' },
    { PRODUCTION_API_HYPERDRIVE_ID: '' }]) {
    await assert.rejects(featureArm('readback:arm', { ...accepted, ...change }, { api }), /environment is incomplete/);
  }
  await assert.rejects(featureArm('deploy:arm', accepted, { api }), /Unsupported feature mode/);
});

test('disarmed apex smoke checks Access and the exact build on healthz only', async (t) => {
  const access = { PRODUCTION_ACCESS_CLIENT_ID: 'a'.repeat(32) + '.access', PRODUCTION_ACCESS_CLIENT_SECRET: 'b'.repeat(64),
    DEPLOY_SHA: sha };
  const anonymous = t.mock.method(globalThis, 'fetch', async () => new Response(null, { status: 302,
    headers: { location: 'https://team.cloudflareaccess.com/cdn-cgi/access/login/nntune.com' } }));
  const request = t.mock.fn(async () => Response.json({ ok: true, build_sha: sha }));
  const now = async () => {};
  const health = 'https://nntune.com/healthz';

  await smokeApex(access, false, request, now);
  assert.deepEqual(anonymous.mock.calls.map(call => call.arguments[0].href), [health]);
  assert.deepEqual(request.mock.calls.map(call => call.arguments[0]), [health]);
  assert.equal(request.mock.calls[0].arguments[1].headers['CF-Access-Client-Id'], access.PRODUCTION_ACCESS_CLIENT_ID);

  await assert.rejects(smokeApex(access, false,
    async () => Response.json({ ok: true, build_sha: 'f'.repeat(40) }), now), /apex smoke failed/);
  anonymous.mock.mockImplementation(async () => Response.json({ ok: true, build_sha: sha }));
  await smokeApex(access, false, request, now);
  assert.equal(request.mock.calls.at(-1).arguments[1].headers['CF-Access-Client-Id'], undefined);
});

test('armed apex smoke checks the public API build, 401 without a bearer and 403 outside the policy',
  async (t) => {
    t.mock.method(globalThis, 'fetch', async () => new Response(null, { status: 401 }));
    const access = { PRODUCTION_ACCESS_CLIENT_ID: 'a'.repeat(32) + '.access', PRODUCTION_ACCESS_CLIENT_SECRET: 'b'.repeat(64),
      DEPLOY_SHA: sha, PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER: 'ntk_' + 'K'.repeat(43) };
    const now = async () => {};
    const json = (status, body) => new Response(JSON.stringify(body), { status });
    const apex = (scoped, lookup = json(404, { error: 'not_found' })) => async (url, init) => {
      assert.deepEqual([init.headers['CF-Access-Client-Id'], init.headers['CF-Access-Client-Secret']], [undefined, undefined]);
      if (url.endsWith('/healthz')) return json(200, { ok: true, build_sha: sha });
      if (!init.headers.authorization) return json(401, { error: 'unauthenticated' });
      return init.method === 'GET' ? lookup : scoped;
    };
    await smokeApex(access, true, apex(json(403, { error: 'forbidden' })), now);
    for (const request of [apex(json(201, {})),
      // An early scope denial answers 403 before the writer lookup and must fail the smoke.
      apex(json(403, { error: 'forbidden' }), json(403, { error: 'forbidden' })),
      apex(json(403, { error: 'forbidden' }), json(503, { error: 'unavailable' }))]) {
      await assert.rejects(smokeApex(access, true, request, now), /apex smoke failed/);
    }
    await assert.rejects(smokeApex({ ...access, PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER: '' }, true,
      apex(json(403, { error: 'forbidden' })), now), /apex smoke failed/);
  });

const apiPlayback = bindings => [...bindings.filter(row => row.name !== 'PRIVATE_PLAYBACK_ENABLED'),
  plain('PRIVATE_PLAYBACK_ENABLED', 'true'), plain('PRIVATE_PLAYBACK_S3_BUCKET', 'nntune-prod'),
  plain('PRIVATE_PLAYBACK_ENVIRONMENT', pins.ENVIRONMENT), plain('PRIVATE_PLAYBACK_LIBRARY', pins.LIBRARY),
  plain('PRIVATE_PLAYBACK_S3_CONFIGURATION', pins.S3_CONFIGURATION), plain('PRIVATE_PLAYBACK_ROOT_VERSION', pins.ROOT_VERSION),
  plain('PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT', 'f'.repeat(64)), secret('PRIVATE_LISTENING_COHORT'),
  { name: 'STREAM', type: 'service', service: 'nntune-stream' }, ...custody];

test('Stream arm readback pins the build, Kofra read-only storage, configuration and custody', async () => {
  const armedEnv = { ...env, ...playbackEnv };
  assert.equal((await checkFeatureStream(provider(base, streamArmed), armedEnv, true)).version, streamVersion);
  await checkFeatureStream(provider(base, streamOff), env, false);
  await assert.rejects(checkFeatureStream(provider(base, streamArmed), env, true), /not enabled/);
  await assert.rejects(checkFeatureStream(provider(base, streamArmed), armedEnv, false), /not disarmed/);
  await assert.rejects(checkFeatureStream(provider(base, streamOff), armedEnv, true), /playback arm differs/);
  await assert.rejects(checkFeatureStream(provider(base, streamArmed.filter(row => row.name !== 'NNTP_POOL')), armedEnv,
    true), /base bindings/);
  for (const drop of ['PRIVATE_PLAYBACK_S3_ENV_SECRET_ACCESS_KEY', 'PRIVATE_PLAYBACK_CUSTODY_SECRET', 'METER_SINK_SECRET',
    'PRIVATE_PLAYBACK_ROOT_VERSION']) {
    await assert.rejects(checkFeatureStream(provider(base, streamArmed.filter(row => row.name !== drop)), armedEnv, true),
      /playback arm differs/);
  }
  const otherConfig = { ...armedEnv, PRIVATE_PLAYBACK_PRODUCTION_S3_CONFIGURATION: '00000000-0000-4000-8000-000000000009' };
  await assert.rejects(checkFeatureStream(provider(base, streamArmed), otherConfig, true), /playback arm differs/);
  for (const [bindings, state] of [[streamArmed, true], [streamOff, false]]) {
    for (const inherited of ['KOFRA_S3_RW_ACCESS_KEY_ID', 'PRIVATE_LISTENING_COHORT', 'PROGRAMMATIC_INGEST_POLICY']) {
      await assert.rejects(checkFeatureStream(provider(base, [...bindings, secret(inherited)]),
        state ? armedEnv : env, state), /base bindings/);
    }
  }
  await assert.rejects(checkFeatureStream(provider(base, streamArmed),
    { ...armedEnv, EXPECTED_CUSTODY_FINGERPRINT: 'a'.repeat(64) }, true), /playback arm differs/);
  assert.equal((await checkFeatureStream(provider(base, streamArmed),
    { ...armedEnv, EXPECTED_CUSTODY_FINGERPRINT: 'f'.repeat(64) }, true)).fingerprint, 'f'.repeat(64));
  for (const extra of [plain('PRIVATE_PLAYBACK_READ_OBSERVATION', 'x'), secret('PRIVATE_PRODUCTION_SMOKE_EXPIRES_AT')]) {
    await assert.rejects(checkFeatureStream(provider(base, [...streamArmed, extra]), armedEnv, true), /base bindings/);
  }
  await assert.rejects(checkFeatureStream(provider(base, streamArmed), { ...armedEnv, DEPLOY_SHA: 'f'.repeat(40) }, true),
    /base bindings/);
});

test('Stream readback requires the exact first-byte selector state', async () => {
  const flag = 'PRIVATE_PLAYBACK_PRODUCTION_PIPELINED_FIRST_BYTE';
  const pipelined = { ...env, ...playbackEnv, [flag]: 'true' };
  const enabled = plain('PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE', 'true');
  const pipelinedStream = [...streamArmed, enabled];
  await checkFeatureStream(provider(base, pipelinedStream), pipelined, true);
  await checkFeatureStream(provider(base, streamOff), pipelined, false);
  for (const [bindings, config, armed] of [
    [streamArmed, pipelined, true],
    [pipelinedStream, { ...pipelined, [flag]: 'false' }, true],
    [[...streamArmed, { ...enabled, type: 'secret_text' }], pipelined, true],
    [[...streamOff, enabled], pipelined, false],
  ]) {
    await assert.rejects(checkFeatureStream(provider(base, bindings), config, armed), /first-byte selector differs/);
  }
});

test('API playback readback follows the Environment arm and disarm turns it off', async () => {
  const armedEnv = { ...env, ...playbackEnv };
  await checkFeatureApi(provider(apiPlayback(armed), streamArmed), armedEnv, true);
  // The serving Stream must still be armed with the same custody fingerprint.
  await assert.rejects(checkFeatureApi(provider(apiPlayback(armed)), armedEnv, true), /Stream playback arm differs/);
  const rotated = streamArmed.map(row => row.name === 'PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT'
    ? plain(row.name, 'a'.repeat(64)) : row);
  await assert.rejects(checkFeatureApi(provider(apiPlayback(armed), rotated), armedEnv, true), /API playback arm differs/);
  await assert.rejects(checkFeatureApi(provider(apiPlayback(armed), streamArmed),
    { ...armedEnv, EXPECTED_CUSTODY_FINGERPRINT: 'a'.repeat(64) }, true), /arm differs/);
  await assert.rejects(checkFeatureApi(provider(apiPlayback(armed).filter(row => row.name !== 'PRIVATE_LISTENING_COHORT'),
    streamArmed), armedEnv, true), /API playback arm differs/);
  // Wrangler inherits secrets, so the API refuses an inherited Stream read credential in either state.
  for (const [bindings, state] of [[apiPlayback(armed), true], [base, false]]) {
    await assert.rejects(checkFeatureApi(provider([...bindings, secret('PRIVATE_PLAYBACK_S3_ENV_ACCESS_KEY_ID')],
      streamArmed), state ? armedEnv : env, state), /base bindings/);
  }
  await assert.rejects(checkFeatureApi(provider(armed), armedEnv, true), /API playback arm differs/);
  await assert.rejects(checkFeatureApi(provider(apiPlayback(armed)), env, true), /not disarmed/);
  await assert.rejects(checkFeatureApi(provider(apiPlayback(base)), armedEnv, false), /not disarmed/);
  await assert.rejects(checkFeatureApi(provider(apiPlayback(armed).filter(row => row.name !== 'STREAM'), streamArmed),
    armedEnv, true), /API playback arm differs/);
});

test('headless playback reads back only on a playback arm with the production stream origin', async () => {
  const headlessEnv = { ...env, ...playbackEnv, HEADLESS_PLAYBACK_PRODUCTION_ENABLED: 'true',
    PRODUCTION_ZONE_ID: streamZone };
  const flags = [plain('HEADLESS_PLAYBACK', '1'), plain('STREAM_PUBLIC_ORIGIN', 'https://stream.nntune.com')];
  await checkFeatureApi(provider([...apiPlayback(armed), ...flags], streamArmed), headlessEnv, true);
  // Requested but not deployed, a foreign origin, or headless without playback is refused.
  await assert.rejects(checkFeatureApi(provider(apiPlayback(armed), streamArmed), headlessEnv, true), /headless/);
  await assert.rejects(checkFeatureApi(provider([...apiPlayback(armed), flags[0],
    plain('STREAM_PUBLIC_ORIGIN', 'https://stream-staging.nntune.com')], streamArmed), headlessEnv, true), /headless/);
  await assert.rejects(checkFeatureApi(provider([...armed, ...flags]),
    { ...env, HEADLESS_PLAYBACK_PRODUCTION_ENABLED: 'true' }, true), /headless/);
  // Left over after the flag is cleared, or after a disarm, it is refused too.
  await assert.rejects(checkFeatureApi(provider([...apiPlayback(armed), ...flags], streamArmed),
    { ...env, ...playbackEnv }, true), /headless/);
  await assert.rejects(checkFeatureApi(provider([...base, flags[0]]), headlessEnv, false), /headless/);
  await checkFeatureApi(provider(base), headlessEnv, false);
  // The hostname must map to the production Stream alone, even if another Worker would also answer 401.
  for (const wrong of [[], [{ ...streamDomain, service: 'nntune-stream-staging' }],
    [{ ...streamDomain, environment: 'staging' }], [streamDomain, { ...streamDomain, service: 'nntune-web' }],
    // A mapping in another (delegated) zone escapes this zone's route scan; a disabled one serves nothing.
    [{ ...streamDomain, zone_id: '8'.repeat(32) }], [{ ...streamDomain, zone_name: 'stream.nntune.com' }],
    [{ ...streamDomain, enabled: false }], [{ ...streamDomain, enabled: undefined }]]) {
    domains = wrong;
    try {
      await assert.rejects(checkFeatureApi(provider([...apiPlayback(armed), ...flags], streamArmed), headlessEnv, true),
        /stream domain differs/);
      await assert.rejects(checkStreamDomain(provider(base), account, streamZone), /stream domain differs/);
    } finally {
      domains = [streamDomain];
    }
  }
  // A Workers Route outranks the custom domain, so any route that could cover the host is refused.
  await checkStreamDomain(provider(base), account, streamZone);
  for (const pattern of ['stream.nntune.com/*', 'stream.nntune.com/play/*', 'https://stream.nntune.com/*',
    '*.nntune.com/*', '*nntune.com/*', 'STREAM.nntune.com/*', '*/*', 'st*am.nntune.com/*', '',
    'stream.nntune.com/p*', 'stream.nntune.com/play/x', 'stream.nntune.com/*/play']) {
    routes = [...apexRoutes, { pattern, script: 'nntune-web' }];
    try {
      await assert.rejects(checkStreamDomain(provider(base), account, streamZone), /stream domain differs/, pattern);
      await assert.rejects(checkFeatureApi(provider([...apiPlayback(armed), ...flags], streamArmed), headlessEnv, true),
        /stream domain differs/);
    } finally {
      routes = apexRoutes;
    }
  }
  for (const pattern of ['stream-staging.nntune.com/*', 'drop.nntune.com/*', '*.example.com/*',
    'stream.nntune.com/v1/art/*', 'stream.nntune.com/healthz']) {
    assert.equal(routeCoversPlay(pattern, 'stream.nntune.com'), false, pattern);
  }
  await assert.rejects(checkStreamDomain(provider(base), account, ''), /stream domain differs/);
});

test('armed headless smoke requires the stream origin to refuse a request without a grant', async (t) => {
  const access = { PRODUCTION_ACCESS_CLIENT_ID: 'a'.repeat(32) + '.access', PRODUCTION_ACCESS_CLIENT_SECRET: 'b'.repeat(64),
    DEPLOY_SHA: sha, PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER: 'ntk_' + 'K'.repeat(43),
    HEADLESS_PLAYBACK_PRODUCTION_ENABLED: 'true' };
  t.mock.method(globalThis, 'fetch', async () => new Response(null, { status: 302,
    headers: { location: 'https://team.cloudflareaccess.com/cdn-cgi/access/login/nntune.com' } }));
  const json = (status, body) => new Response(JSON.stringify(body), { status });
  const seen = [];
  const apex = streamStatus => async (url, init) => {
    seen.push(url);
    if (new URL(url).host === 'stream.nntune.com') return json(streamStatus, {});
    if (url.endsWith('/healthz')) return json(200, { ok: true, build_sha: sha });
    if (!init.headers?.authorization) return json(401, { error: 'unauthenticated' });
    return init.method === 'GET' ? json(404, { error: 'not_found' }) : json(403, { error: 'forbidden' });
  };
  await smokeApex(access, true, apex(401), async () => {});
  assert.equal(seen.filter(url => new URL(url).host === 'stream.nntune.com').join(),
    'https://stream.nntune.com/play/feature-arm-smoke');
  for (const status of [500, 404, 200]) {
    await assert.rejects(smokeApex(access, true, apex(status), async () => {}), /apex smoke failed/);
  }
});

test('playback phases refuse the wrong order', async () => {
  const zone = '9'.repeat(32);
  const accepted = { ...env, ...playbackEnv, PRODUCTION_ZONE_ID: zone, ACCEPTED_SHA: sha, GITHUB_RUN_ATTEMPT: '1',
    PRODUCTION_DB_CA_CERTIFICATE_ID: ca };
  const withZone = inner => async (path, ...rest) => (path === '/zones/' + zone
    ? { result: { id: zone, name: 'nntune.com', account: { id: account }, status: 'active' } } : inner(path, ...rest));
  const phase = name => ({ ...accepted, ACCEPTED_MODE: name, PHASE: name });
  // A Stream that first launch never seeded has no rollback target; a seeded one reports its version.
  const unseeded = async (path, method, body, allowAbsent) =>
    (path.endsWith('/nntune-stream/deployments') && allowAbsent ? null : provider(base)(path));
  assert.equal((await featureArm('prior-stream', phase('stream-arm'), { api: withZone(unseeded) })).version, 'absent');
  assert.equal((await featureArm('prior-stream', phase('stream-arm'), { api: withZone(provider(base)) })).version,
    streamVersion);
  // API arm with playback needs the same-build armed Stream first.
  await assert.rejects(featureArm('verify:arm', phase('api-arm'), { api: withZone(provider(base, streamOff)) }),
    /playback arm differs/);
  // With the Stream gate met, verification proceeds through the CA and Hyperdrive checks.
  await featureArm('verify:arm', phase('api-arm'), { api: withZone(provider(base, streamArmed)) });
  await assert.rejects(featureArm('verify:arm', phase('api-arm'),
    { api: withZone(provider(base, streamArmed, 60)) }), error => !/playback/.test(error.message) &&
    /Hyperdrive/.test(error.message));
  // Stream disarm needs the API playback route already off.
  const off = { ...phase('stream-disarm'), PRIVATE_PLAYBACK_PRODUCTION_ENABLED: 'false' };
  await assert.rejects(featureArm('stream-verify:off', off, { api: withZone(provider(apiPlayback(armed), streamArmed)) }),
    /Disarm the API/);
  await featureArm('stream-verify:off', off, { api: withZone(provider(base, streamArmed)) });
  await assert.rejects(featureArm('stream-verify:arm', { ...phase('stream-arm'), PRIVATE_PLAYBACK_PRODUCTION_ENABLED: 'false' },
    { api: withZone(provider(base)) }), /not enabled/);
  // A Stream rearm would replace shared custody under a live API playback route.
  await assert.rejects(featureArm('stream-verify:arm', phase('stream-arm'),
    { api: withZone(provider(apiPlayback(armed), streamArmed)) }), /Disarm the API/);
  await featureArm('stream-verify:arm', phase('stream-arm'), { api: withZone(provider(base, streamOff)) });
  // The late pre-activation recheck refuses a covering route added after verify, and refuses without the flag.
  const headlessArm = { ...phase('api-arm'), HEADLESS_PLAYBACK_PRODUCTION_ENABLED: 'true' };
  assert.equal(await featureArm('stream-domain:arm', headlessArm, { api: withZone(provider(base)) }), undefined);
  routes = [...apexRoutes, { pattern: 'stream.nntune.com/*', script: 'nntune-web' }];
  try {
    await assert.rejects(featureArm('stream-domain:arm', headlessArm, { api: withZone(provider(base)) }),
      /stream domain differs/);
  } finally {
    routes = apexRoutes;
  }
  await assert.rejects(featureArm('stream-domain:arm', phase('api-arm'), { api: withZone(provider(base)) }),
    /not enabled/);
  await assert.rejects(featureArm('stream-domain:off', headlessArm, { api: withZone(provider(base)) }), /not enabled/);
  assert.equal((await featureArm('stream-readback:arm', phase('stream-arm'),
    { api: withZone(provider(base, streamArmed)) })).version, streamVersion);
});

test('API cleanup drops the inherited MUSIC-P1 fixture only when unarmed', async () => {
  const zone = '9'.repeat(32);
  const phaseEnv = { ...env, ACCEPTED_MODE: 'api-arm', PHASE: 'api-arm', ACCEPTED_SHA: sha,
    PRODUCTION_ZONE_ID: zone, GITHUB_RUN_ATTEMPT: '1', DEPLOY_API_TOKEN: 'deploy-token' };
  const withZone = inner => async path => path === '/zones/' + zone
    ? { result: { id: zone, name: 'nntune.com', account: { id: account }, status: 'active' } } : inner(path);
  const leftover = [...base, secret('MUSIC_P1_FIXTURE_PLAN')];
  const api = withZone(provider(leftover));
  const deletes = [];
  const request = async (url, init) => {
    deletes.push([new URL(url).pathname, init.method]);
    return new Response(JSON.stringify({ success: true, errors: [], result: null }));
  };
  await assert.rejects(checkFeatureApi(provider(leftover), env, false), /fixture state differs/);
  await featureArm('drop-music-fixture:off', phaseEnv, { api, request });
  assert.equal(deletes.length, 1);
  assert.match(deletes[0][0], /\/secrets\/MUSIC_P1_FIXTURE_PLAN$/);
  assert.equal(deletes[0][1], 'DELETE');
  await assert.rejects(featureArm('drop-music-fixture:off', phaseEnv,
    { api: withZone(provider([...leftover, plain('MUSIC_P1_FIXTURE_ENABLED', '1')])), request }),
  /still armed/);
  assert.equal(deletes.length, 1);
});

test('API playback custody is checked before deploy, and a deploy without playback drops the cohort', async () => {
  const zone = '9'.repeat(32);
  const accepted = { ...env, ...playbackEnv, PRODUCTION_ZONE_ID: zone, ACCEPTED_SHA: sha, GITHUB_RUN_ATTEMPT: '1',
    ACCEPTED_MODE: 'api-arm', PHASE: 'api-arm', EXPECTED_CUSTODY_FINGERPRINT: 'f'.repeat(64) };
  const withZone = inner => async (path) => (path === '/zones/' + zone
    ? { result: { id: zone, name: 'nntune.com', account: { id: account }, status: 'active' } } : inner(path));
  await featureArm('custody:arm', accepted, { api: withZone(provider(base, streamArmed)) });
  await assert.rejects(featureArm('custody:arm', { ...accepted, EXPECTED_CUSTODY_FINGERPRINT: 'a'.repeat(64) },
    { api: withZone(provider(base, streamArmed)) }), /playback arm differs/);
  await assert.rejects(featureArm('custody:arm', { ...accepted, PRIVATE_PLAYBACK_PRODUCTION_ENABLED: 'false' },
    { api: withZone(provider(base, streamArmed)) }), /not enabled/);
  const deletes = [];
  const request = async (url, init) => {
    deletes.push([url, init.method, init.headers.Authorization]);
    return new Response(JSON.stringify({ success: true, errors: [], result: null }), { status: 200 });
  };
  const off = { ...accepted, DEPLOY_API_TOKEN: 'deploy-token' };
  const withCohort = [...base, secret('PRIVATE_LISTENING_COHORT')];
  await featureArm('drop-cohort:off', off, { api: withZone(provider(withCohort)), request });
  assert.equal(deletes.length, 1);
  assert.match(deletes[0][0], /\/workers\/scripts\/nntune-api\/secrets\/PRIVATE_LISTENING_COHORT$/);
  assert.deepEqual(deletes[0].slice(1), ['DELETE', 'Bearer deploy-token']);
  await featureArm('drop-cohort:off', off, { api: withZone(provider(base)), request });
  assert.equal(deletes.length, 1);
  // The off readback refuses a kept cohort.
  await assert.rejects(checkFeatureApi(provider(withCohort), env, false), /not disarmed/);
});
