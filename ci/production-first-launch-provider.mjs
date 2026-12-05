import { X509Certificate } from 'node:crypto';
import { workerRequestHasNoErrors } from './production-maintenance/seed.mjs';

export const DOMAIN = 'nntune.com';
const DATABASE = 'nntunev2_production';
const PLANETSCALE_CA_SHA256 = '96bcec06264976f37460779acf28c5a7cfe8a3c0aae11a8ffcee05c0bddf08c6';
export const API = 'nntune-api';
const ROOT = 'https://api.cloudflare.com/client/v4';
export const HEX = /^[0-9a-f]{32}$/;
export const SHA = /^[0-9a-f]{40}$/;
export const UUID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
const WORKER_VERSION = /^\/accounts\/[0-9a-f]{32}\/workers\/workers\/[0-9a-f]{32}\/versions\/[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
const WORKER_DEPLOYMENT = /^\/accounts\/[0-9a-f]{32}\/workers\/scripts\/nntune-(?:api|stream)\/deployments\/[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;

export class WorkerVersionRetirementError extends Error {
  constructor(status, errors, target = 'version') {
    super(`Cloudflare Worker ${target} retirement refused`);
    this.target = target;
    this.status = status;
    this.codes = Array.isArray(errors) ? errors.map(error => error?.code)
      .filter(code => Number.isSafeInteger(code) && code > 0 && code <= 9_999_999).slice(0, 8) : [];
  }
}

export function requireMatch(condition, reason) {
  if (!condition) throw new Error(reason);
}

export function cloudflare(token, request = fetch) {
  requireMatch(token, 'Missing protected Cloudflare token');
  return async (path, method = 'GET', body, allowAbsent = false) => {
    const reply = await request(ROOT + path, {
      method, redirect: 'error', signal: AbortSignal.timeout(15_000),
      headers: { Authorization: 'Bearer ' + token, 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    }).catch(() => { throw new Error('Cloudflare request outcome unknown'); });
    if (reply.status === 404 && allowAbsent) return null;
    const retirement = method === 'DELETE' &&
      (WORKER_VERSION.test(path) ? 'version' : WORKER_DEPLOYMENT.test(path) && 'deployment');
    requireMatch(reply.ok || retirement, 'Cloudflare refused with HTTP ' + reply.status);
    const data = await reply.json().catch(error => {
      if (error instanceof SyntaxError) return null;
      throw new Error('Cloudflare request outcome unknown', { cause: error });
    });
    const confirmed = reply.ok && data?.success === true && workerRequestHasNoErrors(path, method, data.errors);
    if (retirement && !confirmed) throw new WorkerVersionRetirementError(reply.status, data?.errors, retirement);
    requireMatch(confirmed, 'Cloudflare result unavailable');
    return data;
  };
}

export async function listing(request, path) {
  const values = [];
  for (let page = 1; page <= 50; page += 1) {
    const { result, result_info: info } = await request(path + '?per_page=50&page=' + page);
    requireMatch(Array.isArray(result) && result.length <= 50, 'Cloudflare inventory shape refused');
    values.push(...result);
    if (info?.page === page && Number.isInteger(info.total_count) && values.length === info.total_count) return values;
    if (result.length < 50 && (info?.total_count === undefined || values.length === info.total_count)) return values;
  }
  throw new Error('Cloudflare inventory incomplete');
}

export async function serving(api, account, name, workersDev = false) {
  const path = `/accounts/${account}/workers/scripts/${name}`;
  const [{ result: deployments }, { result: subdomain }] = await Promise.all([
    api(path + '/deployments'), api(path + '/subdomain'),
  ]);
  const deployed = deployments?.deployments?.[0];
  requireMatch(UUID.test(deployed?.id) && deployed.strategy === 'percentage' &&
    deployed.versions?.length === 1 && deployed.versions[0].percentage === 100 &&
    UUID.test(deployed.versions[0].version_id) && subdomain?.enabled === workersDev &&
    subdomain.previews_enabled === false, 'Worker deployment or direct endpoint not pinned');
  return { path, id: deployed.id, version: deployed.versions[0].version_id };
}

export async function checkApi(api, { account, sha, hyperdrive, inviteRequired }, prior = sha) {
  const live = await serving(api, account, API);
  const { result } = await api(live.path + '/versions/' + live.version);
  const bindings = result?.resources?.bindings;
  requireMatch(result?.id === live.version && Array.isArray(bindings), 'API version readback unavailable');
  const byName = new Map(bindings.map(binding => [binding.name, binding]));
  const off = ['MB_DB', 'SUBSONIC_REST_ENABLED', 'PRIVATE_TRIAL_UPLOAD_ENABLED',
    'PRIVATE_LISTENING_COHORT', 'INGEST_STAGING_ENABLED', 'PROGRAMMATIC_INGEST_WRITER_DB',
    'PROGRAMMATIC_INGEST_AUTH_DB', 'STREAM'];
  const build = byName.get('BUILD_SHA')?.text;
  requireMatch(byName.size === bindings.length &&
    (build === sha || SHA.test(prior) && build === prior) && byName.get('RP_ID')?.text === DOMAIN &&
    byName.get('RP_ORIGIN')?.text === 'https://' + DOMAIN &&
    byName.get('HYPERDRIVE')?.type === 'hyperdrive' && byName.get('HYPERDRIVE')?.id === hyperdrive &&
    byName.get('HYPERDRIVE_CACHING_DISABLED')?.text === '1' &&
    byName.get('PRIVATE_PLAYBACK_ENABLED')?.text === 'false' &&
    byName.get('INVITES_REQUIRED')?.text === inviteRequired && off.every(name => !byName.has(name)),
  'API candidate, database binding or dormant settings differ');
  const { result: settings } = await api(live.path + '/settings');
  requireMatch(settings?.observability?.redact_query_string === true, 'API query redaction not confirmed');
  return { ...live, build };
}

export function hyperdriveTlsPolicy(env) {
  const ca = env.PRODUCTION_DB_CA_CERTIFICATE_ID;
  requireMatch(UUID.test(ca), 'Production Hyperdrive CA pin is missing or invalid');
  return { sslmode: 'verify-full', ca_certificate_id: ca };
}

export async function checkHyperdriveCa(api, account, ca) {
  const path = `/accounts/${account}/mtls_certificates/${ca}`;
  const [{ result: cert }, { result: associations }] = await Promise.all([
    api(path), api(path + '/associations'),
  ]);
  requireMatch(cert?.id === ca && cert.ca === true && typeof cert.certificates === 'string' &&
    /^-----BEGIN CERTIFICATE-----\r?\n[A-Za-z0-9+/=\r\n]+-----END CERTIFICATE-----\s*$/.test(cert.certificates),
  'Production Hyperdrive CA is not a single CA certificate');
  const certificate = new X509Certificate(cert.certificates);
  requireMatch(certificate.ca && certificate.fingerprint256.replaceAll(':', '').toLowerCase() === PLANETSCALE_CA_SHA256,
    'Production Hyperdrive CA fingerprint differs');
  requireMatch(Array.isArray(associations) &&
    associations.some(row => row?.service === 'hyperdrive' && row.status === 'active'),
  'Production Hyperdrive CA association is not active');
}

export async function checkHyperdrive(api, { account, hyperdrive, host, user, database = DATABASE }, env) {
  const tls = hyperdriveTlsPolicy(env);
  const { result } = await api(`/accounts/${account}/hyperdrive/configs/${hyperdrive}`);
  requireMatch(result?.id === hyperdrive && result.origin?.database === database &&
    host?.endsWith('.psdb.cloud') && result.origin.host === host && result.origin.port === 5432 &&
    result.origin.scheme === 'postgres' &&
    user && result.origin.user === user && result.caching?.disabled === true &&
    hyperdrive !== env.HYPERDRIVE_ID_STAGING && hyperdrive !== env.HYPERDRIVE_ID_PROD,
  'Hyperdrive database, origin, runtime identity or cache policy differs');
  requireMatch(result.mtls?.sslmode === tls.sslmode && result.mtls.ca_certificate_id === tls.ca_certificate_id &&
    result.mtls.mtls_certificate_id == null, 'Production Hyperdrive TLS policy differs');
  return result;
}

export async function provisionHyperdrive(api, pins, env) {
  const { account, host, user } = pins;
  const mtls = hyperdriveTlsPolicy(env);
  const password = env.PRODUCTION_DB_RUNTIME_PASSWORD;
  requireMatch(/^[a-z0-9.-]+\.psdb\.cloud$/.test(host) && /^[a-z0-9_]+\.[a-z0-9]{10,12}$/.test(user) &&
    password && password.length <= 2048, 'Production runtime credentials are incomplete');
  await checkHyperdriveCa(api, account, mtls.ca_certificate_id);
  const path = `/accounts/${account}/hyperdrive/configs`;
  const name = 'nntune-app-production';
  const matches = (await listing(api, path)).filter(row => row.name === name);
  requireMatch(matches.length <= 1, 'Multiple production Hyperdrive configurations matched');
  const config = matches[0] ?? (await api(path, 'POST', { name, mtls, caching: { disabled: true },
    origin: { database: DATABASE, scheme: 'postgres', host, port: 5432, user, password } })).result;
  requireMatch(HEX.test(config?.id), 'Production Hyperdrive identity unavailable');
  await checkHyperdrive(api, { ...pins, hyperdrive: config.id }, env);
  return config.id;
}
