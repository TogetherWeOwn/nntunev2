// Post-launch production feature arm: programmatic ingest Hyperdrives, Stream and API arm readback and apex smoke.
// All diagnostics are fixed strings. Never print provider objects or secret-bearing exception text.
import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { setTimeout as delay } from 'node:timers/promises';
import { productionSmokeAccess, verifyProductionAccessDenial } from '../bin/smoke.mjs';
import {
  API, DOMAIN, HEX, SHA, UUID, checkHyperdrive, checkHyperdriveCa, cloudflare, hyperdriveTlsPolicy, listing,
  requireMatch, serving,
} from './production-first-launch-provider.mjs';

const INGEST = {
  PROGRAMMATIC_INGEST_AUTH_DB: { kind: 'AUTH', role: 'nntune_ingest_session_auth_production' },
  PROGRAMMATIC_INGEST_WRITER_DB: { kind: 'WRITER', role: 'nntune_ingest_session_writer_production' },
};
const INGEST_SECRETS = ['PROGRAMMATIC_INGEST_POLICY', 'PROGRAMMATIC_INGEST_MEDIA_ROOT',
  'PROGRAMMATIC_INGEST_DATABASE_OID', 'NATIVE_REST_PEPPER_BASE64', 'NATIVE_REST_PEPPER_VERSION',
  'KOFRA_S3_RW_ACCESS_KEY_ID', 'KOFRA_S3_RW_SECRET_ACCESS_KEY'];
const FULFILMENT_DB = 'REQUEST_FULFILMENT_INGEST_DB';
const FULFILMENT_CRON = '*/5 * * * *';
const SOURCE_SECRETS = ['MUSIC_SOURCE_BASE_URL', 'MUSIC_SOURCE_API_KEY', 'MUSIC_SOURCE_CALLBACK'];
const FULFILMENT_SECRETS = ['REQUEST_FULFILMENT_OWNER_ID',
  'REQUEST_FULFILMENT_INGEST_POLICY', 'REQUEST_FULFILMENT_INGEST_BEARER'];
const INGEST_VARS = { PROGRAMMATIC_INGEST_PRODUCTION_ENABLED: 'true', PROGRAMMATIC_INGEST_S3_BUCKET: 'nntune-prod',
  PROGRAMMATIC_INGEST_S3_ORIGIN: 'https://s3.kofra.app' };
const SUBSONIC = ['SUBSONIC_REST_ENABLED', 'SUBSONIC_INDEX_PEPPER'];
const NEVER = ['INGEST_STAGING_ENABLED', 'SUBSONIC_MEASUREMENT_STAGE', 'PRIVATE_TRIAL_UPLOAD_ENABLED', ...SUBSONIC];
const STREAM = 'nntune-stream';
const MB = 'nntune-mb-production';
const LEGACY_MB_HYPERDRIVES = ['f446a99b2ae147549049d6d02298eb48', '1c6460d5112448888031973c87f671bc'];
const KOFRA = { bucket: 'nntune-prod', endpoint: 'https://s3.kofra.app', regions: ['auto', 'us-east-1'] };
// Shared custody both Workers need while playback is armed. Stream alone holds the read-only pair.
const PLAYBACK_SECRETS = ['PRIVATE_PLAYBACK_ROOT_KEY', 'PRIVATE_PLAYBACK_CUSTODY_SECRET', 'PLAY_GRANT_SECRET',
  'METER_SINK_SECRET'];
const STREAM_READ_SECRETS = ['PRIVATE_PLAYBACK_S3_ENV_ACCESS_KEY_ID', 'PRIVATE_PLAYBACK_S3_ENV_SECRET_ACCESS_KEY'];
// Wrangler inherits secrets across deploys, so each readback refuses the other Worker's credentials.
const STREAM_NEVER = ['PRIVATE_PLAYBACK_READ_OBSERVATION', 'PRIVATE_PRODUCTION_SMOKE_EXPIRES_AT',
  'PRIVATE_LISTENING_COHORT', ...INGEST_SECRETS, ...FULFILMENT_SECRETS, ...SOURCE_SECRETS, FULFILMENT_DB];
const API_NEVER_READ = [...STREAM_READ_SECRETS, 'PRIVATE_PLAYBACK_S3_ACCESS_KEY_ID',
  'PRIVATE_PLAYBACK_S3_SECRET_ACCESS_KEY'];
const FINGERPRINT = /^[0-9a-f]{64}$/;
// Headless `ntk_` playback rides on an API arm whose ingest and playback arms are both on.
const STREAM_ORIGIN = 'https://stream.' + DOMAIN;
const ART_ORIGIN = 'https://art.' + DOMAIN;
const HEADLESS = { HEADLESS_PLAYBACK: '1', STREAM_PUBLIC_ORIGIN: STREAM_ORIGIN };
const headless = (env, armed) => armed && env.HEADLESS_PLAYBACK_PRODUCTION_ENABLED === 'true';

// Could a zone route pattern match a `/play/` request on the stream host? Patterns are `host/path` with an
// optional scheme, a leading host wildcard (`*.example.com`, `*example.com`) and a trailing path wildcard.
// Anything else unexpected counts as a match.
function routeCovers(pattern, host, pathPrefix) {
  const [, hostPart = '', path = ''] = String(pattern ?? '').replace(/^[a-z]+:\/\//i, '').match(/^([^/]*)(.*)$/) ?? [];
  const target = hostPart.toLowerCase();
  if (!target || /[^a-z0-9.*-]/.test(target) || target.slice(1).includes('*') || path.slice(0, -1).includes('*')) {
    return true;
  }
  if (!(target === host || (target.startsWith('*') && host.endsWith(target.slice(1))))) return false;
  if (!path.endsWith('*')) return path.startsWith(pathPrefix);
  const prefix = path.slice(0, -1);
  return pathPrefix.startsWith(prefix) || prefix.startsWith(pathPrefix);
}

export function routeCoversPlay(pattern, host) {
  return routeCovers(pattern, host, '/play/');
}

// The advertised hostname must be the production Stream's only custom domain mapping, and no Workers Route
// (which takes precedence over a custom domain) may cover its play path.
export async function checkStreamDomain(api, account, zone) {
  const host = new URL(STREAM_ORIGIN).hostname;
  requireMatch(HEX.test(zone ?? ''), 'Production stream domain differs');
  const [{ result }, { result: routes }] = await Promise.all([
    api(`/accounts/${account}/workers/domains?hostname=${host}`), api(`/zones/${zone}/workers/routes`),
  ]);
  requireMatch(Array.isArray(result) && result.length === 1 && result[0].hostname === host &&
    result[0].service === STREAM && result[0].environment === 'production' && result[0].enabled === true &&
    result[0].zone_id === zone && result[0].zone_name === DOMAIN && Array.isArray(routes) &&
    !routes.some(route => routeCoversPlay(route?.pattern, host)), 'Production stream domain differs');
}

// The armed Worker must carry the custody fingerprint this job rendered, when the job rendered one.
function fingerprint(byName, env) {
  const value = byName.get('PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT')?.text;
  return FINGERPRINT.test(value ?? '') && (!env.EXPECTED_CUSTODY_FINGERPRINT ||
    value === env.EXPECTED_CUSTODY_FINGERPRINT) ? value : null;
}

// The protected Environment's playback pins. Only an explicit `true` arms playback.
function playback(env) {
  if (env.PRIVATE_PLAYBACK_PRODUCTION_ENABLED !== 'true') return null;
  const pins = Object.fromEntries(['ENVIRONMENT', 'LIBRARY', 'S3_CONFIGURATION', 'ROOT_VERSION']
    .map(name => [name, env[`PRIVATE_PLAYBACK_PRODUCTION_${name}`]]));
  requireMatch(Object.values(pins).every(value => UUID.test(value ?? '')) &&
    KOFRA.regions.includes(env.KOFRA_S3_REGION), 'Production playback pins differ');
  const pipelined = env.PRIVATE_PLAYBACK_PRODUCTION_PIPELINED_FIRST_BYTE ?? '';
  requireMatch(['', 'false', 'true'].includes(pipelined), 'Invalid production pipelined first-byte selector');
  return { ...pins, region: env.KOFRA_S3_REGION, pipelined: pipelined === 'true' };
}

async function versionBindings(api, account, name) {
  const live = await serving(api, account, name);
  const { result } = await api(live.path + '/versions/' + live.version);
  const bindings = result?.resources?.bindings;
  requireMatch(result?.id === live.version && Array.isArray(bindings), 'Worker version readback unavailable');
  const byName = new Map(bindings.map(binding => [binding.name, binding]));
  requireMatch(byName.size === bindings.length, 'Worker version readback unavailable');
  return { live, byName };
}

const text = (byName, values) => Object.entries(values).every(([name, value]) => byName.get(name)?.text === value);
const secrets = (byName, names) => names.every(name => byName.get(name)?.type === 'secret_text');

async function fulfilmentCron(api, path) {
  const { result } = await api(path);
  const schedules = result?.schedules;
  requireMatch(Array.isArray(schedules) && schedules.length <= 1 &&
    schedules.every(schedule => schedule?.cron === FULFILMENT_CRON), 'Production fulfilment cron differs');
  return schedules.length === 1;
}

async function mbPrior(api, account, recovering = false) {
  const path = `/accounts/${account}/workers/scripts/${MB}/deployments`;
  const inventory = await api(path, 'GET', undefined, true);
  if (!inventory) return { version: 'absent' };
  const active = inventory.result?.deployments?.[0];
  // A known split rollout triggers recovery but cannot count as a confirmed serving version.
  if (recovering && UUID.test(active?.id) && active.strategy === 'percentage' &&
    Array.isArray(active.versions) && active.versions.length > 1 &&
    active.versions.every(row => UUID.test(row?.version_id) && Number.isFinite(row.percentage) &&
      row.percentage > 0 && row.percentage < 100)) {
    return { version: 'mixed' };
  }
  return serving(api, account, MB);
}

const approvedMirrorId = (id, env) => HEX.test(id ?? '') && id === env.PRODUCTION_MB_HYPERDRIVE_ID &&
  ![env.PRODUCTION_API_HYPERDRIVE_ID, env.PRODUCTION_PROGRAMMATIC_INGEST_AUTH_DB_ID,
    env.PRODUCTION_PROGRAMMATIC_INGEST_WRITER_DB_ID, ...LEGACY_MB_HYPERDRIVES].includes(id);

async function checkMusicBrainzBoundary(api, account, zone) {
  const [routes, domains] = await Promise.all([
    listing(api, `/zones/${zone}/workers/routes`),
    listing(api, `/accounts/${account}/workers/domains`),
  ]);
  requireMatch(!routes.some(route => route.script === MB) &&
    !domains.some(domain => domain.service === MB), 'Production MusicBrainz is publicly routed');
}

async function checkMusicBrainzWorker(api, env, armed) {
  const { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, PRODUCTION_ZONE_ID: zone } = env;
  await checkMusicBrainzBoundary(api, account, zone);
  const { live, byName } = await versionBindings(api, account, MB);
  requireMatch(text(byName, { BUILD_SHA: sha, ENVIRONMENT: 'production' }) && !byName.has('MB_BACKEND') && (armed
    ? text(byName, { ART_ENABLED: '1' }) && !byName.has('MB_STAGING_DISABLED') &&
      byName.get('MB_DB')?.type === 'hyperdrive' && byName.get('MB_DB').id === env.PRODUCTION_MB_HYPERDRIVE_ID &&
      byName.get('MB_CACHE')?.type === 'kv_namespace' &&
      byName.get('MB_CACHE').namespace_id === '9664ceed71464521bb6baae2d9374006' &&
      byName.get('ART_CACHE')?.type === 'r2_bucket' && byName.get('ART_CACHE').bucket_name === 'nntunev2-art-prod'
    : text(byName, { MB_STAGING_DISABLED: '1' }) &&
      ['ART_ENABLED', 'MB_DB', 'MB_CACHE', 'ART_CACHE'].every(name => !byName.has(name))),
  'Production MusicBrainz version or bindings differ');
  return live;
}

function artworkRequested(env) {
  const flag = env.ART_PRODUCTION_ENABLED ?? '';
  requireMatch(['', 'false', 'true'].includes(flag), 'Invalid production artwork flag');
  return flag === 'true';
}

function artworkOrigin(env) {
  const origin = env.PRODUCTION_ART_PUBLIC_ORIGIN || ART_ORIGIN;
  requireMatch([ART_ORIGIN, STREAM_ORIGIN].includes(origin), 'Invalid production artwork origin');
  return origin;
}

function checkArtworkBinding(byName, env) {
  const mirror = env.PRODUCTION_MB_HYPERDRIVE_ID;
  const art = byName.get('ART_MB');
  requireMatch(artworkRequested(env) ? Boolean(mirror) &&
    text(byName, { ART_ENABLED: '1', ART_PUBLIC_ORIGIN: artworkOrigin(env) }) &&
    art?.type === 'service' && art.service === MB
    : art === undefined && !byName.has('ART_ENABLED') && !byName.has('ART_PUBLIC_ORIGIN'),
  'Production API artwork state differs');
}

async function checkArtworkWorker(api, env) {
  requireMatch(SHA.test(env.PRODUCTION_MB_WORKER_SHA ?? ''), 'Production MusicBrainz build pin is missing');
  return checkMusicBrainzWorker(api, { ...env, DEPLOY_SHA: env.PRODUCTION_MB_WORKER_SHA }, true);
}

export async function setArtworkRoute(api, env, armed, request = fetch, wait = delay) {
  const { CLOUDFLARE_ACCOUNT_ID: account, PRODUCTION_ZONE_ID: zone, DEPLOY_SHA: sha } = env;
  const routesPath = `/zones/${zone}/workers/routes`;
  if (!armed) {
    const patterns = [ART_ORIGIN, STREAM_ORIGIN].map(origin => new URL(origin).hostname + '/v1/art/*');
    const owned = async () => (await listing(api, routesPath)).filter(row =>
      patterns.includes(row?.pattern) && row.script === API);
    const routes = await owned();
    requireMatch(routes.every(row => HEX.test(row.id ?? '')), 'Production artwork route ID unavailable');
    for (const route of routes) await api(routesPath + '/' + route.id, 'DELETE');
    requireMatch(!(await owned()).length, 'Production artwork route still serves');
    return;
  }
  const origin = artworkOrigin(env);
  const host = new URL(origin).hostname;
  const pattern = host + '/v1/art/*';
  const find = async () => {
    const matches = (await listing(api, routesPath)).filter(row => routeCovers(row?.pattern, host, '/v1/art/'));
    requireMatch(matches.length <= 1 && matches.every(row =>
      row.pattern === pattern && row.script === API && HEX.test(row.id ?? '')),
    'Production artwork route conflicts with an existing route');
    return matches[0];
  };
  const prior = await find();
  requireMatch(artworkRequested(env), 'Production artwork is not enabled');
  const { byName } = await versionBindings(api, account, API);
  requireMatch(text(byName, { BUILD_SHA: sha }), 'Production artwork API version differs');
  checkApiMusicBrainzBinding(byName, env.PRODUCTION_MB_HYPERDRIVE_ID);
  checkArtworkBinding(byName, env);
  await checkArtworkWorker(api, env);
  if (origin === STREAM_ORIGIN) await checkStreamDomain(api, account, zone);
  else {
    const { result } = await api(`/accounts/${account}/workers/domains?hostname=${host}`);
    requireMatch(Array.isArray(result) && result.length === 0, 'Production artwork hostname already maps to a Worker');
  }
  let created;
  try {
    if (!prior) {
      const { result } = await api(routesPath, 'POST', { pattern, script: API });
      requireMatch(HEX.test(result?.id ?? ''), 'Production artwork route creation was not confirmed');
      created = result.id;
    }
    requireMatch((await find())?.id === (prior?.id ?? created), 'Production artwork route readback differs');
    for (let attempt = 0; attempt < 5; attempt += 1) {
      const placeholder = await request(origin + '/v1/art/placeholder', {
        method: 'HEAD', redirect: 'manual', signal: AbortSignal.timeout(5_000),
      }).catch(() => null);
      if (placeholder?.status === 200 && placeholder.headers.get('content-type') === 'image/png') return;
      if (attempt < 4) await wait(2000);
    }
    throw new Error('Production public artwork smoke failed');
  } catch (error) {
    if (!prior) {
      try {
        // The serialized phase confirmed absence before POST. Recover a lost response by exact ownership.
        const id = created ?? (await find())?.id;
        if (id) await api(routesPath + '/' + id, 'DELETE', undefined, true);
        requireMatch(!await find(), 'Production artwork route still serves');
      } catch {
        throw new Error('Production artwork route rollback was not confirmed. Run art-unroute.', { cause: error });
      }
    }
    throw error;
  }
}

// Read back the serving Stream version for the exact build and playback state.
export async function checkFeatureStream(api, env, armed) {
  const { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha } = env;
  const pins = armed ? playback(env) : null;
  requireMatch(!armed || pins, 'Production playback is not enabled');
  const { live, byName } = await versionBindings(api, account, STREAM);
  requireMatch(text(byName, { BUILD_SHA: sha, ENVIRONMENT: 'production' }) &&
    byName.get('API')?.type === 'service' && byName.get('API').service === API &&
    byName.get('NNTP_POOL')?.type === 'durable_object_namespace' && byName.get('NNTP_POOL').class_name === 'NntpPool' &&
    STREAM_NEVER.every(name => !byName.has(name)), 'Stream candidate or base bindings differ');
  if (pins) {
    requireMatch(text(byName, {
      PRIVATE_PLAYBACK_ENABLED: 'true', PRIVATE_PLAYBACK_S3_BUCKET: KOFRA.bucket,
      PRIVATE_PLAYBACK_S3_ENDPOINT: KOFRA.endpoint, PRIVATE_PLAYBACK_S3_REGION: pins.region,
      PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS: 'true', PRIVATE_PLAYBACK_S3_CONFIGURATION: pins.S3_CONFIGURATION,
      PRIVATE_PLAYBACK_ROOT_VERSION: pins.ROOT_VERSION,
    }) && secrets(byName, [...STREAM_READ_SECRETS, ...PLAYBACK_SECRETS]) && fingerprint(byName, env),
    'Production Stream playback arm differs');
  } else {
    requireMatch(text(byName, { PRIVATE_PLAYBACK_ENABLED: 'false' }), 'Production Stream playback is not disarmed');
  }
  const selector = byName.get('PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE');
  requireMatch(pins?.pipelined ? selector?.type === 'plain_text' && selector.text === 'true' : !selector,
    'Production Stream first-byte selector differs');
  return { ...live, fingerprint: pins ? fingerprint(byName, env) : null };
}

function ingestTarget(env, binding) {
  const { kind, role } = INGEST[binding];
  const id = env[`PRODUCTION_PROGRAMMATIC_INGEST_${kind}_DB_ID`];
  const user = env[`PRODUCTION_PROGRAMMATIC_INGEST_${kind}_LOGIN`];
  requireMatch(typeof user === 'string' && new RegExp(`^${role}\\.[a-z0-9]{10,12}$`).test(user),
    'Production ingest login differs');
  return { id, user, kind, name: `nntune-ingest-${kind.toLowerCase()}-production` };
}

// Reviewed per-login role CONNECTION LIMIT and Hyperdrive pool cap. verify-logins proves the live role limit.
// Read lazily, inside the CLI's fixed-text handler, so modes that never check an ingest pool never depend on it.
const PLAN_PATH = new URL('./production-ingest-connection-plan.json', import.meta.url);

// Hyperdrive's origin_connection_limit is a soft cap (Window 3 saw it overshoot by one), and its default of 60
// exhausted a 4-connection login there. A pool must stay strictly below the role limit by at least the headroom,
// and at or above Hyperdrive's minimum cap of 5.
const MIN_POOL = 5;
export function poolFitsRole(pool, roleLimit, headroom) {
  return [pool, roleLimit, headroom].every(Number.isSafeInteger) && pool >= MIN_POOL && headroom >= 1 &&
    pool + headroom <= roleLimit;
}

export async function checkMusicBrainzHyperdrive(api, env) {
  const { CLOUDFLARE_ACCOUNT_ID: account, PRODUCTION_MB_HYPERDRIVE_ID: hyperdrive,
    PRODUCTION_MB_DB_HOST: host, PRODUCTION_MB_DB_LOGIN: user, PRODUCTION_MB_DB_NAME: database,
    PRODUCTION_MB_BRANCH_ID: readerBranch } = env;
  const appBranch = env.PRODUCTION_DB_RUNTIME_LOGIN?.split('.').at(-1);
  requireMatch(approvedMirrorId(hyperdrive, env) &&
    /^[a-z0-9.-]+\.psdb\.cloud$/.test(host ?? '') && host !== env.PRODUCTION_DB_HOST &&
    /^[a-z0-9]{10,12}$/.test(readerBranch ?? '') && user === `nntune_mb_production_reader.${readerBranch}` &&
    appBranch && readerBranch !== appBranch && database === 'postgres',
  'Production MusicBrainz reader pins differ');
  const config = await checkHyperdrive(api, { account, hyperdrive, host, user, database }, env);
  // The provisioning plan gives this role six connections, allowing one beyond the pool cap.
  const reviewedCap = 5;
  requireMatch(env.PRODUCTION_MB_HYPERDRIVE_ORIGIN_CONNECTION_LIMIT === String(reviewedCap) && config.origin_connection_limit === reviewedCap,
    'Production MusicBrainz pool differs');
}

export function ingestConnectionPlan(kind, plan = JSON.parse(readFileSync(PLAN_PATH, 'utf8'))) {
  const login = plan?.logins?.[kind.toLowerCase()];
  requireMatch(poolFitsRole(login?.hyperdrive_origin_connection_limit, login?.role_connection_limit, plan?.headroom),
    'Production ingest connection plan lacks headroom');
  return { pool: login.hyperdrive_origin_connection_limit, role: login.role_connection_limit, headroom: plan.headroom };
}

// The create request for one login: cache-disabled, verify-full and capped at the reviewed pool.
function ingestHyperdriveRequest(env, binding, { host, mtls, password }) {
  const { user, kind, name } = ingestTarget(env, binding);
  return { name, mtls, caching: { disabled: true }, origin_connection_limit: ingestConnectionPlan(kind).pool,
    origin: { database: 'nntunev2_production', scheme: 'postgres', host, port: 5432, user, password } };
}

// The shared checks, then the live pool cap against the login's reviewed role limit.
async function checkIngestHyperdrive(api, target, env, kind) {
  const config = await checkHyperdrive(api, target, env);
  const { role, headroom } = ingestConnectionPlan(kind);
  requireMatch(poolFitsRole(config.origin_connection_limit, role, headroom),
    'Production ingest Hyperdrive pool exceeds the login connection limit');
}

async function checkFulfilmentHyperdrive(api, account, env) {
  const { PRODUCTION_REQUEST_FULFILMENT_DB_ID: hyperdrive, PRODUCTION_REQUEST_FULFILMENT_LOGIN: user } = env;
  requireMatch(HEX.test(hyperdrive ?? '') &&
    /^nntune_fulfilment_ingest_production\.[a-z0-9]{10,12}$/.test(user ?? ''),
  'Production fulfilment Hyperdrive pin differs');
  await checkIngestHyperdrive(api, { account, host: env.PRODUCTION_DB_HOST, user, hyperdrive }, env, 'WRITER');
}

// Two separate cache-disabled verify-full configurations, one per dedicated login.
export async function provisionIngestHyperdrives(api, { account, host }, env) {
  const mtls = hyperdriveTlsPolicy(env);
  await checkHyperdriveCa(api, account, mtls.ca_certificate_id);
  requireMatch(/^[a-z0-9.-]+\.psdb\.cloud$/.test(host ?? ''), 'Production database host differs');
  const path = `/accounts/${account}/hyperdrive/configs`;
  const existing = await listing(api, path);
  const ids = {};
  for (const binding of Object.keys(INGEST)) {
    const { user, kind, name } = ingestTarget(env, binding);
    const password = env[`PRODUCTION_PROGRAMMATIC_INGEST_${kind}_PASSWORD`];
    const matches = existing.filter(row => row.name === name);
    requireMatch(matches.length <= 1, 'Multiple production ingest Hyperdrive configurations matched');
    requireMatch(matches.length === 1 || (password && password.length <= 2048), 'Production ingest password missing');
    const config = matches[0] ??
      (await api(path, 'POST', ingestHyperdriveRequest(env, binding, { host, mtls, password }))).result;
    requireMatch(HEX.test(config?.id), 'Production ingest Hyperdrive identity unavailable');
    await checkIngestHyperdrive(api, { account, host, user, hyperdrive: config.id }, env, kind);
    ids[binding] = config.id;
  }
  requireMatch(new Set([...Object.values(ids), env.PRODUCTION_API_HYPERDRIVE_ID]).size === 3,
    'Production Hyperdrive targets must be distinct');
  return ids;
}

function checkApiMusicBrainzBinding(byName, mirror) {
  const binding = byName.get('MB_DB');
  requireMatch(mirror ? HEX.test(mirror) && binding?.type === 'hyperdrive' && binding.id === mirror
    : binding === undefined, 'Production API MusicBrainz binding differs');
}

// Read back the serving API version for the exact build and arm state.
// Playback rides on the API arm only while the protected Environment enables it; disarm turns it off.
export async function checkFeatureApi(api, env, armed) {
  const { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, PRODUCTION_API_HYPERDRIVE_ID: app } = env;
  const pins = armed ? playback(env) : null;
  const { live, byName } = await versionBindings(api, account, API);
  requireMatch(API_NEVER_READ.every(name => !byName.has(name)) && byName.get('BUILD_SHA')?.text === sha &&
    byName.get('RP_ORIGIN')?.text === 'https://' + DOMAIN && byName.get('RP_ID')?.text === DOMAIN &&
    byName.get('HYPERDRIVE')?.type === 'hyperdrive' && byName.get('HYPERDRIVE').id === app &&
    byName.get('HYPERDRIVE_CACHING_DISABLED')?.text === '1' && NEVER.every(name => !byName.has(name)),
  'API candidate or base bindings differ');
  checkApiMusicBrainzBinding(byName, env.PRODUCTION_MB_HYPERDRIVE_ID);
  checkArtworkBinding(byName, env);
  if (armed) {
    for (const binding of Object.keys(INGEST)) {
      const { id } = ingestTarget(env, binding);
      requireMatch(HEX.test(id ?? '') && byName.get(binding)?.type === 'hyperdrive' && byName.get(binding).id === id,
        'Production ingest database binding differs');
      await checkIngestHyperdrive(api, { account, host: env.PRODUCTION_DB_HOST, user: ingestTarget(env, binding).user,
        hyperdrive: id }, env, INGEST[binding].kind);
    }
    requireMatch(Object.entries(INGEST_VARS).every(([name, text]) => byName.get(name)?.text === text) &&
      INGEST_SECRETS.every(name => byName.get(name)?.type === 'secret_text'), 'Production ingest arm differs');
  } else {
    requireMatch(byName.get('PROGRAMMATIC_INGEST_PRODUCTION_ENABLED') === undefined &&
      Object.keys(INGEST).every(name => !byName.has(name)), 'Production ingest is not disarmed');
  }
  if (pins) {
    requireMatch(text(byName, {
      PRIVATE_PLAYBACK_ENABLED: 'true', PRIVATE_PLAYBACK_S3_BUCKET: KOFRA.bucket,
      PRIVATE_PLAYBACK_ENVIRONMENT: pins.ENVIRONMENT, PRIVATE_PLAYBACK_LIBRARY: pins.LIBRARY,
      PRIVATE_PLAYBACK_S3_CONFIGURATION: pins.S3_CONFIGURATION, PRIVATE_PLAYBACK_ROOT_VERSION: pins.ROOT_VERSION,
    }) && byName.get('STREAM')?.type === 'service' && byName.get('STREAM').service === STREAM &&
      secrets(byName, [...PLAYBACK_SECRETS, 'PRIVATE_LISTENING_COHORT']), 'Production API playback arm differs');
    // The serving Stream must still be the same-build arm holding the same custody set.
    const stream = await checkFeatureStream(api, env, true);
    requireMatch(fingerprint(byName, env) === stream.fingerprint, 'Production API playback arm differs');
  } else {
    // Wrangler keeps an earlier cohort, which would later lock the owner out of Library once it expires.
    requireMatch(text(byName, { PRIVATE_PLAYBACK_ENABLED: 'false' }) && !byName.has('STREAM') &&
      !byName.has('PRIVATE_LISTENING_COHORT'), 'Production API playback is not disarmed');
  }
  requireMatch(headless(env, armed) ? Boolean(pins) && text(byName, HEADLESS)
    : Object.keys(HEADLESS).every(name => !byName.has(name)), 'Production headless playback state differs');
  const musicFixture = armed && env.MUSIC_P1_PRODUCTION_FIXTURE_ENABLED === 'true';
  requireMatch(musicFixture
    ? Boolean(pins) && !headless(env, armed) && byName.get('MUSIC_P1_FIXTURE_ENABLED')?.text === '1' &&
      byName.get('MUSIC_P1_FIXTURE_PLAN')?.type === 'secret_text'
    : !byName.has('MUSIC_P1_FIXTURE_ENABLED') && !byName.has('MUSIC_P1_FIXTURE_PLAN'),
  'Production MUSIC-P1 fixture state differs');
  if (headless(env, armed)) await checkStreamDomain(api, account, env.PRODUCTION_ZONE_ID);
  const queue = armed && env.REQUEST_FULFILMENT_PRODUCTION_ENABLED === 'true';
  const catalogueWriter = queue || (armed && env.MUSIC_P1_PRODUCTION_FIXTURE_ENABLED === 'true');
  if (catalogueWriter) {
    const binding = byName.get(FULFILMENT_DB);
    requireMatch(Boolean(pins) && text(byName, { REQUEST_FULFILMENT_SOURCE_AUDIO: '1' }) &&
      secrets(byName, FULFILMENT_SECRETS) && binding?.type === 'hyperdrive' &&
      binding.id === env.PRODUCTION_REQUEST_FULFILMENT_DB_ID, 'Production catalogue writer arm differs');
  } else {
    requireMatch(!byName.has('REQUEST_FULFILMENT_SOURCE_AUDIO') && !byName.has(FULFILMENT_DB),
      'Production catalogue writer is still armed');
  }
  requireMatch(queue ? text(byName, { REQUEST_FULFILMENT_ENABLED: '1' }) && secrets(byName, SOURCE_SECRETS) &&
    byName.get('MB_DB')?.type === 'hyperdrive' &&
    byName.get('MB_DB')?.id === env.PRODUCTION_MB_HYPERDRIVE_ID : !byName.has('REQUEST_FULFILMENT_ENABLED'),
  'Production fulfilment arm differs');
  requireMatch(await fulfilmentCron(api, live.path + '/schedules') === queue, 'Production fulfilment cron differs');
  const { result: settings } = await api(live.path + '/settings');
  requireMatch(settings?.observability?.redact_query_string === true, 'API query redaction not confirmed');
  return live;
}

// Through the Access service token while Access guards the apex: health at the exact build and, when armed, ingest authority.
export async function smokeApex(env, armed, request = fetch, wait = delay) {
  const base = 'https://' + DOMAIN;
  const healthPath = '/healthz';
  const ingestPath = '/v1/ingest/sessions';
  const access = await verifyProductionAccessDenial(base, armed ? ingestPath : healthPath).then(() => productionSmokeAccess(env), () => null);
  const headers = access ? { 'CF-Access-Client-Id': access.id, 'CF-Access-Client-Secret': access.secret } : {};
  for (let attempt = 0; attempt < 8; attempt += 1) {
    try {
      const health = await request(base + healthPath, { headers, redirect: 'manual', cache: 'no-store',
        signal: AbortSignal.timeout(5000) });
      const body = health.ok ? await health.json() : null;
      requireMatch(body?.ok === true && body.build_sha === env.DEPLOY_SHA, 'Production API build differs');
      // The workflow checks the disarmed flag and bindings on the serving version before smoke.
      if (armed) {
        const create = await request(base + ingestPath, { method: 'POST', redirect: 'manual',
          cache: 'no-store', signal: AbortSignal.timeout(5000), headers: { ...headers, 'content-type': 'application/json' },
          body: '{}' });
        const reply = await create.json().catch(() => null);
        requireMatch(create.status === 401 && reply?.error === 'unauthenticated', 'Production ingest route state differs');
        // The admitted credential authenticates through both logins and the policy, then a
        // library outside the policy is refused before any session or storage write.
        const bearer = env.PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER;
        requireMatch(/^ntk_[A-Za-z0-9]{43}$/.test(bearer ?? ''), 'Production ingest smoke bearer missing');
        const scoped = await request(base + ingestPath, { method: 'POST', redirect: 'manual',
          cache: 'no-store', signal: AbortSignal.timeout(10_000), headers: { ...headers,
            authorization: 'Bearer ' + bearer, 'content-type': 'application/json',
            'idempotency-key': 'feature-arm-smoke' },
          body: JSON.stringify({ library_id: randomUUID(), plaintext_bytes: 1, plaintext_sha256: '00'.repeat(32),
            title: 'smoke', artist: 'smoke' }) });
        const refused = await scoped.json().catch(() => null);
        requireMatch(scoped.status === 403 && refused?.error === 'forbidden', 'Production ingest authority differs');
        // A fresh session ID passes scope authorization and reaches the writer's status lookup.
        const status = await request(base + ingestPath + '/' + randomUUID(), { method: 'GET', redirect: 'manual',
          cache: 'no-store', signal: AbortSignal.timeout(10_000),
          headers: { ...headers, authorization: 'Bearer ' + bearer } });
        const missing = await status.json().catch(() => null);
        requireMatch(status.status === 404 && missing?.error === 'not_found', 'Production ingest writer lookup differs');
      }
      if (headless(env, armed)) {
        // The advertised origin is attached and refuses a request without a grant. Not a playback proof:
        // see docs/ops/production-playback-arm.md#headless-playback for the acceptance run.
        const play = await request(STREAM_ORIGIN + '/play/feature-arm-smoke', { redirect: 'manual', cache: 'no-store',
          signal: AbortSignal.timeout(5000) });
        requireMatch(play.status === 401, 'Production stream origin differs');
      }
      return;
    } catch {
      if (attempt < 7) await wait(5000);
    }
  }
  throw new Error('Production ingest apex smoke failed');
}

export async function featureArm(mode, env, { api = cloudflare(env.CLOUDFLARE_API_TOKEN), request = fetch } = {}) {
  const { CLOUDFLARE_ACCOUNT_ID: account, PRODUCTION_ZONE_ID: zone, DEPLOY_SHA: sha } = env;
  requireMatch(SHA.test(sha ?? '') && sha === env.ACCEPTED_SHA && env.ACCEPTED_MODE === env.PHASE &&
    HEX.test(account ?? '') && HEX.test(zone ?? '') && HEX.test(env.PRODUCTION_API_HYPERDRIVE_ID ?? '') &&
    env.GITHUB_RUN_ATTEMPT === '1', 'Wrong accepted candidate or protected mode');
  const { result } = await api('/zones/' + zone);
  requireMatch(result?.id === zone && result.name === DOMAIN && result.account?.id === account &&
    result.status === 'active', 'Production zone or account differs');
  if (mode === 'subsonic-off' && ['api-arm', 'api-disarm'].includes(env.PHASE)) {
    const [{ result: routes }, { live, byName }] = await Promise.all([
      api('/zones/' + zone + '/workers/routes'), versionBindings(api, account, API),
    ]);
    const { result: recent } = await api(live.path + '/versions?deployable=true');
    const latest = recent?.items?.sort((a, b) => b.metadata.created_on.localeCompare(a.metadata.created_on))[0]?.id;
    requireMatch(UUID.test(latest), 'Latest deployable API version is unavailable');
    const { result: upload } = await api(live.path + '/versions/' + latest);
    requireMatch(Array.isArray(routes) && !routes.some(route => route.pattern === DOMAIN + '/rest/*') &&
      upload?.id === latest && Array.isArray(upload.resources?.bindings) &&
      SUBSONIC.every(name => !byName.has(name) && !upload.resources.bindings.some(row => row.name === name)),
    'Run the protected Subsonic rollback before replacing the API');
    return null;
  }
  if (mode === 'restore-fulfilment-cron') {
    const { live, byName } = await versionBindings(api, account, API);
    requireMatch(live.version === env.PRIOR_VERSION, 'The rollback version is not serving');
    const active = text(byName, { REQUEST_FULFILMENT_ENABLED: '1', REQUEST_FULFILMENT_SOURCE_AUDIO: '1' });
    const path = live.path + '/schedules';
    if (await fulfilmentCron(api, path) !== active) {
      await cloudflare(env.DEPLOY_API_TOKEN, request)(path, 'PUT', active ? [{ cron: FULFILMENT_CRON }] : []);
      requireMatch(await fulfilmentCron(api, path) === active, 'Production fulfilment cron restore was not confirmed');
    }
    return null;
  }
  if (mode === 'hyperdrive') return provisionIngestHyperdrives(api, { account, host: env.PRODUCTION_DB_HOST }, env);
  // The serving version before a deploy is the same-job rollback target.
  if (mode === 'prior') return serving(api, account, API);
  if (mode === 'api-mb-readback') {
    requireMatch(['api-arm', 'api-disarm'].includes(env.PHASE), 'Production API MusicBrainz phase differs');
    const { byName } = await versionBindings(api, account, API);
    requireMatch(text(byName, { BUILD_SHA: sha }), 'Production API MusicBrainz build differs');
    checkApiMusicBrainzBinding(byName, env.PRODUCTION_MB_HYPERDRIVE_ID);
    await checkMusicBrainzHyperdrive(api, env);
    return null;
  }
  if (mode === 'prior-mb') return mbPrior(api, account, true);
  // A first launch admitted on a staging receipt never seeded Stream: no rollback target exists, and
  // nothing routes to it until an API playback arm reads it back armed.
  if (mode === 'prior-stream') {
    const deployments = `/accounts/${account}/workers/scripts/${STREAM}/deployments`;
    if (!(await api(deployments, 'GET', undefined, true))) return { version: 'absent' };
    return serving(api, account, STREAM);
  }
  const [check, state] = mode.split(':');
  requireMatch(['verify', 'readback', 'smoke', 'stream-verify', 'stream-readback', 'custody', 'drop-cohort',
    'stream-domain', 'drop-music-fixture', 'mb-verify', 'mb-readback', 'art-route'].includes(check) &&
    ['arm', 'off'].includes(state), 'Unsupported feature mode');
  if (check === 'art-route') return setArtworkRoute(api, env, state === 'arm', request);
  if (check === 'mb-readback') return checkMusicBrainzWorker(api, env, state === 'arm');
  if (check === 'mb-verify') {
    await checkMusicBrainzBoundary(api, account, zone);
    if (state === 'arm') {
      await checkHyperdriveCa(api, account, hyperdriveTlsPolicy(env).ca_certificate_id);
      await checkMusicBrainzHyperdrive(api, env);
    } else {
      const { byName } = await versionBindings(api, account, API);
      const ingestPath = `/accounts/${account}/workers/scripts/nntune-ingest/deployments`;
      const ingest = await api(ingestPath, 'GET', undefined, true) && await versionBindings(api, account, 'nntune-ingest');
      requireMatch(!byName.has('ART_MB') && ingest?.byName.get('MB_API')?.service !== MB,
        'Disarm API and ingest MusicBrainz consumers first');
    }
    const prior = await mbPrior(api, account);
    if (prior.version !== 'absent') {
      const { live, byName } = await versionBindings(api, account, MB);
      const db = byName.get('MB_DB');
      requireMatch(live.version === prior.version && (!db || db.type === 'hyperdrive' && approvedMirrorId(db.id, env)),
        'Prior MusicBrainz version changed or binds an unapproved Hyperdrive');
      requireMatch(!byName.has('MB_BACKEND'), 'Prior MusicBrainz version binds a snapshot selector');
    }
    return prior;
  }
  // Immediately before an armed headless deploy: the stream host is still the production Stream's alone.
  if (check === 'stream-domain') {
    requireMatch(state === 'arm' && headless(env, true), 'Production headless playback is not enabled');
    return checkStreamDomain(api, account, zone);
  }
  // Before an API playback deploy: the rendered custody must already match the serving Stream.
  if (check === 'custody') {
    requireMatch(state === 'arm' && playback(env) && FINGERPRINT.test(env.EXPECTED_CUSTODY_FINGERPRINT ?? ''),
      'Production playback is not enabled');
    return checkFeatureStream(api, env, true);
  }
  // After an API deploy without playback: remove an inherited cohort. The delete deploys a new version.
  if (check === 'drop-music-fixture') {
    requireMatch(state === 'off' && env.MUSIC_P1_PRODUCTION_FIXTURE_ENABLED !== 'true', 'Unsupported feature mode');
    const { live, byName } = await versionBindings(api, account, API);
    requireMatch(!byName.has('MUSIC_P1_FIXTURE_ENABLED'), 'Production MUSIC-P1 fixture is still armed');
    if (byName.has('MUSIC_P1_FIXTURE_PLAN')) {
      await cloudflare(env.DEPLOY_API_TOKEN, request)(live.path + '/secrets/MUSIC_P1_FIXTURE_PLAN', 'DELETE');
    }
    return null;
  }
  if (check === 'drop-cohort') {
    requireMatch(state === 'off', 'Unsupported feature mode');
    const { live, byName } = await versionBindings(api, account, API);
    if (byName.has('PRIVATE_LISTENING_COHORT')) {
      await cloudflare(env.DEPLOY_API_TOKEN, request)(live.path + '/secrets/PRIVATE_LISTENING_COHORT', 'DELETE');
    }
    return null;
  }
  // Stream changes shared custody, so both Stream phases need the API playback route already off.
  // An API playback arm needs the same-build Stream armed with the same storage configuration.
  if (check === 'stream-verify') {
    requireMatch(state === 'off' || playback(env), 'Production playback is not enabled');
    const apiLive = await versionBindings(api, account, API);
    requireMatch(apiLive.byName.get('PRIVATE_PLAYBACK_ENABLED')?.text === 'false',
      'Disarm the API playback route before Stream');
    return null;
  }
  if (check === 'stream-readback') return checkFeatureStream(api, env, state === 'arm');
  if (check === 'verify') {
    if (state === 'arm' && playback(env)) await checkFeatureStream(api, env, true);
    if (headless(env, state === 'arm')) await checkStreamDomain(api, account, zone);
    const host = env.PRODUCTION_DB_HOST;
    await checkHyperdriveCa(api, account, hyperdriveTlsPolicy(env).ca_certificate_id);
    await checkHyperdrive(api, { account, host, user: env.PRODUCTION_DB_RUNTIME_LOGIN,
      hyperdrive: env.PRODUCTION_API_HYPERDRIVE_ID }, env);
    if (env.PRODUCTION_MB_HYPERDRIVE_ID) await checkMusicBrainzHyperdrive(api, env);
    if (['api-arm', 'api-disarm'].includes(env.PHASE) && artworkRequested(env)) {
      await checkArtworkWorker(api, env);
      if (artworkOrigin(env) === STREAM_ORIGIN && !headless(env, state === 'arm')) {
        await checkStreamDomain(api, account, zone);
      }
    }
    if (state === 'arm') {
      for (const binding of Object.keys(INGEST)) {
        const { id, user, kind } = ingestTarget(env, binding);
        requireMatch(HEX.test(id ?? ''), 'Production ingest Hyperdrive pin differs');
        await checkIngestHyperdrive(api, { account, host, user, hyperdrive: id }, env, kind);
      }
      if (env.REQUEST_FULFILMENT_PRODUCTION_ENABLED === 'true') {
        requireMatch(env.PRODUCTION_REQUEST_FULFILMENT_SHA === sha && playback(env),
          'Production fulfilment approval differs');
        requireMatch(Boolean(env.PRODUCTION_MB_HYPERDRIVE_ID), 'Production fulfilment requires the MusicBrainz reader');
      }
      if (env.REQUEST_FULFILMENT_PRODUCTION_ENABLED === 'true' || env.MUSIC_P1_PRODUCTION_FIXTURE_ENABLED === 'true') {
        await checkFulfilmentHyperdrive(api, account, env);
      }
    }
    return null;
  }
  if (check === 'readback') return checkFeatureApi(api, env, state === 'arm');
  return smokeApex(env, state === 'arm', request);
}

if (import.meta.main) {
  try {
    const result = await featureArm(process.argv[2], process.env);
    if (process.argv[2] === 'hyperdrive') {
      for (const [binding, id] of Object.entries(result)) console.log(`Verified ${binding} Hyperdrive ${id}`);
    } else if (process.argv[2] === 'prior' || process.argv[2]?.startsWith('readback:')) {
      console.log(`API_VERSION=${result.version}`);
    } else if (process.argv[2] === 'prior-stream' || process.argv[2]?.startsWith('stream-readback:')) {
      console.log(`STREAM_VERSION=${result.version}`);
    } else if (process.argv[2] === 'prior-mb' || /^mb-(verify|readback):/.test(process.argv[2] ?? '')) {
      console.log(`MB_VERSION=${result.version}`);
    }
    console.log('Protected feature-arm check passed');
  } catch {
    console.error('Feature-arm operation refused. Reconcile protected records and provider audit before retrying.');
    process.exitCode = 1;
  }
}
