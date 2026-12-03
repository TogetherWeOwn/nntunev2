// Post-launch production feature arm: programmatic ingest Hyperdrives, API arm readback and apex smoke.
// All diagnostics are fixed strings. Never print provider objects or secret-bearing exception text.
import { randomUUID } from 'node:crypto';
import { setTimeout as delay } from 'node:timers/promises';
import { productionSmokeAccess, verifyProductionAccessDenial } from '../bin/smoke.mjs';
import {
  API, DOMAIN, HEX, SHA, checkHyperdrive, checkHyperdriveCa, cloudflare, hyperdriveTlsPolicy, listing,
  requireMatch, serving,
} from './production-first-launch-provider.mjs';

const INGEST = {
  PROGRAMMATIC_INGEST_AUTH_DB: { kind: 'AUTH', role: 'nntune_ingest_session_auth_production' },
  PROGRAMMATIC_INGEST_WRITER_DB: { kind: 'WRITER', role: 'nntune_ingest_session_writer_production' },
};
const INGEST_SECRETS = ['PROGRAMMATIC_INGEST_POLICY', 'PROGRAMMATIC_INGEST_MEDIA_ROOT',
  'PROGRAMMATIC_INGEST_DATABASE_OID', 'NATIVE_REST_PEPPER_BASE64', 'NATIVE_REST_PEPPER_VERSION',
  'KOFRA_S3_RW_ACCESS_KEY_ID', 'KOFRA_S3_RW_SECRET_ACCESS_KEY'];
const INGEST_VARS = { PROGRAMMATIC_INGEST_PRODUCTION_ENABLED: 'true', PROGRAMMATIC_INGEST_S3_BUCKET: 'nntune-prod',
  PROGRAMMATIC_INGEST_S3_ORIGIN: 'https://s3.kofra.app' };
const NEVER = ['INGEST_STAGING_ENABLED', 'SUBSONIC_MEASUREMENT_STAGE', 'PRIVATE_TRIAL_UPLOAD_ENABLED'];

function ingestTarget(env, binding) {
  const { kind, role } = INGEST[binding];
  const id = env[`PRODUCTION_PROGRAMMATIC_INGEST_${kind}_DB_ID`];
  const user = env[`PRODUCTION_PROGRAMMATIC_INGEST_${kind}_LOGIN`];
  requireMatch(typeof user === 'string' && new RegExp(`^${role}\\.[a-z0-9]{10,12}$`).test(user),
    'Production ingest login differs');
  return { id, user, kind, name: `nntune-ingest-${kind.toLowerCase()}-production` };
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
    const config = matches[0] ?? (await api(path, 'POST', { name, mtls, caching: { disabled: true },
      origin: { database: 'nntunev2_production', scheme: 'postgres', host, port: 5432, user, password } })).result;
    requireMatch(HEX.test(config?.id), 'Production ingest Hyperdrive identity unavailable');
    await checkHyperdrive(api, { account, host, user, hyperdrive: config.id }, env);
    ids[binding] = config.id;
  }
  requireMatch(new Set([...Object.values(ids), env.PRODUCTION_API_HYPERDRIVE_ID]).size === 3,
    'Production Hyperdrive targets must be distinct');
  return ids;
}

// Read back the serving API version for the exact build and arm state.
export async function checkFeatureApi(api, env, armed) {
  const { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, PRODUCTION_API_HYPERDRIVE_ID: app } = env;
  const live = await serving(api, account, API);
  const { result } = await api(live.path + '/versions/' + live.version);
  const bindings = result?.resources?.bindings;
  requireMatch(result?.id === live.version && Array.isArray(bindings), 'API version readback unavailable');
  const byName = new Map(bindings.map(binding => [binding.name, binding]));
  requireMatch(byName.size === bindings.length && byName.get('BUILD_SHA')?.text === sha &&
    byName.get('RP_ORIGIN')?.text === 'https://' + DOMAIN && byName.get('RP_ID')?.text === DOMAIN &&
    byName.get('HYPERDRIVE')?.type === 'hyperdrive' && byName.get('HYPERDRIVE').id === app &&
    byName.get('HYPERDRIVE_CACHING_DISABLED')?.text === '1' && NEVER.every(name => !byName.has(name)),
  'API candidate or base bindings differ');
  if (armed) {
    for (const binding of Object.keys(INGEST)) {
      const { id } = ingestTarget(env, binding);
      requireMatch(HEX.test(id ?? '') && byName.get(binding)?.type === 'hyperdrive' && byName.get(binding).id === id,
        'Production ingest database binding differs');
      await checkHyperdrive(api, { account, host: env.PRODUCTION_DB_HOST, user: ingestTarget(env, binding).user,
        hyperdrive: id }, env);
    }
    requireMatch(Object.entries(INGEST_VARS).every(([name, text]) => byName.get(name)?.text === text) &&
      INGEST_SECRETS.every(name => byName.get(name)?.type === 'secret_text'), 'Production ingest arm differs');
  } else {
    requireMatch(byName.get('PROGRAMMATIC_INGEST_PRODUCTION_ENABLED') === undefined &&
      Object.keys(INGEST).every(name => !byName.has(name)), 'Production ingest is not disarmed');
  }
  const { result: settings } = await api(live.path + '/settings');
  requireMatch(settings?.observability?.redact_query_string === true, 'API query redaction not confirmed');
  return live;
}

// Through the Access service token: health at the exact build, and the create route's arm state.
export async function smokeApex(env, armed, request = fetch, wait = delay) {
  const base = 'https://' + DOMAIN;
  const { id, secret } = productionSmokeAccess(env);
  const headers = { 'CF-Access-Client-Id': id, 'CF-Access-Client-Secret': secret };
  for (let attempt = 0; attempt < 8; attempt += 1) {
    try {
      await verifyProductionAccessDenial(base, '/v1/ingest/sessions');
      const health = await request(base + '/healthz', { headers, redirect: 'manual', cache: 'no-store',
        signal: AbortSignal.timeout(5000) });
      const body = health.ok ? await health.json() : null;
      requireMatch(body?.ok === true && body.build_sha === env.DEPLOY_SHA, 'Production API build differs');
      const create = await request(base + '/v1/ingest/sessions', { method: 'POST', redirect: 'manual',
        cache: 'no-store', signal: AbortSignal.timeout(5000), headers: { ...headers, 'content-type': 'application/json' },
        body: '{}' });
      const reply = await create.json().catch(() => null);
      requireMatch(armed ? create.status === 401 && reply?.error === 'unauthenticated'
        : create.status === 404 && reply?.error === 'not_found', 'Production ingest route state differs');
      if (armed) {
        // The admitted credential authenticates through both logins and the policy, then a
        // library outside the policy is refused before any session or storage write.
        const bearer = env.PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER;
        requireMatch(/^ntk_[A-Za-z0-9]{43}$/.test(bearer ?? ''), 'Production ingest smoke bearer missing');
        const scoped = await request(base + '/v1/ingest/sessions', { method: 'POST', redirect: 'manual',
          cache: 'no-store', signal: AbortSignal.timeout(10_000), headers: { ...headers,
            authorization: 'Bearer ' + bearer, 'content-type': 'application/json',
            'idempotency-key': 'feature-arm-smoke' },
          body: JSON.stringify({ library_id: randomUUID(), plaintext_bytes: 1, plaintext_sha256: '00'.repeat(32),
            title: 'smoke', artist: 'smoke' }) });
        const refused = await scoped.json().catch(() => null);
        requireMatch(scoped.status === 403 && refused?.error === 'forbidden', 'Production ingest authority differs');
        // A fresh session ID passes scope authorization and reaches the writer's status lookup.
        const status = await request(base + '/v1/ingest/sessions/' + randomUUID(), { method: 'GET', redirect: 'manual',
          cache: 'no-store', signal: AbortSignal.timeout(10_000),
          headers: { ...headers, authorization: 'Bearer ' + bearer } });
        const missing = await status.json().catch(() => null);
        requireMatch(status.status === 404 && missing?.error === 'not_found', 'Production ingest writer lookup differs');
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
  if (mode === 'hyperdrive') return provisionIngestHyperdrives(api, { account, host: env.PRODUCTION_DB_HOST }, env);
  // The serving version before a deploy is the same-job rollback target.
  if (mode === 'prior') return serving(api, account, API);
  const [check, state] = mode.split(':');
  requireMatch(['verify', 'readback', 'smoke'].includes(check) && ['arm', 'off'].includes(state),
    'Unsupported feature mode');
  if (check === 'verify') {
    const host = env.PRODUCTION_DB_HOST;
    await checkHyperdriveCa(api, account, hyperdriveTlsPolicy(env).ca_certificate_id);
    await checkHyperdrive(api, { account, host, user: env.PRODUCTION_DB_RUNTIME_LOGIN,
      hyperdrive: env.PRODUCTION_API_HYPERDRIVE_ID }, env);
    if (state === 'arm') {
      for (const binding of Object.keys(INGEST)) {
        const { id, user } = ingestTarget(env, binding);
        requireMatch(HEX.test(id ?? ''), 'Production ingest Hyperdrive pin differs');
        await checkHyperdrive(api, { account, host, user, hyperdrive: id }, env);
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
    }
    console.log('Protected feature-arm check passed');
  } catch {
    console.error('Feature-arm operation refused. Reconcile protected records and provider audit before retrying.');
    process.exitCode = 1;
  }
}
