import { randomBytes } from 'node:crypto';
import { existsSync, readFileSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { setTimeout } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import {
  cloudflare, HEX, listing, requireMatch, serving, SHA, UUID,
} from '../production-first-launch-provider.mjs';

const name = 'nntune-mail-relay';
const stagedRecipient = 'no-delivery@example.invalid';
const senderDomain = 'notify.nntune.com';
const bearerPattern = /^[0-9a-f]{64}$/;
const recoveryFile = 'mail-relay-recovery.json';
const fenceRetryDelays = [0, 2_000, 6_000, 12_000];
const observability = {
  enabled: true,
  head_sampling_rate: 1,
  redact_query_string: true,
  logs: { enabled: true, head_sampling_rate: 1, invocation_logs: true, persist: true },
  traces: { enabled: true, head_sampling_rate: 1, persist: true },
};
const disabledObservability = {
  enabled: false,
  logs: { enabled: false, invocation_logs: false },
  traces: { enabled: false },
};

export function relayConfig({ production, recipient, sha, account }) {
  requireMatch(SHA.test(sha) && HEX.test(account), 'Mail relay candidate or account differs');
  requireMatch(/^[^\s@,<>]+@[^\s@,<>]+\.[^\s@,<>]+$/.test(recipient) && recipient.length <= 254 &&
    (production ? recipient !== stagedRecipient : recipient === stagedRecipient), 'Mail relay recipient differs');
  return {
    name: production ? name : name + '-staging',
    account_id: account,
    main: fileURLToPath(new URL('./worker.mjs', import.meta.url)),
    compatibility_date: '2026-10-01',
    workers_dev: true,
    preview_urls: false,
    observability,
    vars: { BUILD_SHA: sha },
    ...(production ? { send_email: [{ name: 'EMAIL', destination_address: recipient }] } : {}),
  };
}

function deploymentPin(pin) {
  requireMatch(pin && Object.keys(pin).length === 4 && HEX.test(pin.worker_id) &&
    UUID.test(pin.deployment_id) && UUID.test(pin.version_id) && SHA.test(pin.build_sha),
    'Mail relay deployment pin differs');
  return pin;
}

function recoveryPin(raw, sha) {
  if (!raw) return null;
  const pin = deploymentPin(JSON.parse(raw));
  requireMatch(pin.build_sha !== sha, 'Mail relay recovery pin differs');
  return pin;
}

function exactWorker(workers, workerId) {
  const found = workers.filter(worker => worker.name === name);
  requireMatch(found.length === 1 && found[0].id === workerId, 'Mail relay recovery Worker differs');
  return found[0];
}

export async function verifyReplacement(api, account, workers, rawPin, sha, recipient, refresh = false) {
  const pin = recoveryPin(rawPin, sha);
  if (!pin) {
    requireMatch(!workers.some(worker => worker.name === name), 'Mail relay already exists');
    return null;
  }
  const worker = exactWorker(workers, pin.worker_id);
  requireMatch(Array.isArray(worker.references?.domains) &&
    Object.values(worker.references).every(rows => Array.isArray(rows) && rows.length === 0),
    'Mail relay recovery routing differs');
  const live = await serving(api, account, name, refresh);
  requireMatch(live.id === pin.deployment_id && live.version === pin.version_id,
    'Pinned mail relay deployment differs');
  await verifyBindings(api, live, pin.build_sha, true, recipient);
  if (refresh) await verifyObservability(api, live.path + '/settings', true);
  return pin;
}

export async function fenceReplacement(api, account, sha, rawPin, prepared, wait = setTimeout) {
  const pin = recoveryPin(rawPin, sha);
  requireMatch(pin && HEX.test(account) && SHA.test(sha) &&
    prepared?.account === account && prepared.sha === sha && prepared.workerId === pin.worker_id,
    'Mail relay recovery intent differs');
  const base = `/accounts/${account}/workers`;
  const path = base + '/scripts/' + name + '/subdomain';
  for (const delay of fenceRetryDelays) {
    if (delay) await wait(delay);
    try {
      exactWorker(await listing(api, base + '/workers'), pin.worker_id);
      const { result: edge } = await api(path);
      requireMatch(typeof edge?.enabled === 'boolean' && typeof edge.previews_enabled === 'boolean',
        'Mail relay recovery exposure is unknown');
      if (edge.enabled || edge.previews_enabled) {
        await api(path, 'POST', { enabled: false, previews_enabled: false });
      }
      const { result: fenced } = await api(path);
      requireMatch(fenced?.enabled === false && fenced.previews_enabled === false,
        'Re-fencing the mail relay could not be verified');
      return;
    } catch (error) {
      const transient = /^(Cloudflare request outcome unknown|Cloudflare refused with HTTP (408|429|5\d\d))$/;
      if (!transient.test(error?.message) || delay === fenceRetryDelays.at(-1)) throw error;
    }
  }
}

export async function finishPublish(env, api, wait) {
  const { CLOUDFLARE_ACCOUNT_ID, DEPLOY_SHA, PUBLISH_OUTCOME, PRODUCTION_MAIL_RELAY_REPLACEMENT, RUNNER_TEMP } = env;
  const intent = join(RUNNER_TEMP, recoveryFile);
  if (!existsSync(intent)) return;
  if (PUBLISH_OUTCOME !== 'success') {
    const prepared = JSON.parse(readFileSync(intent));
    const budget = AbortSignal.timeout(85_000);
    const provider = api ?? cloudflare(env.CLOUDFLARE_API_TOKEN, (url, options) => fetch(url, {
      ...options, signal: AbortSignal.any([options.signal, budget]),
    }));
    await fenceReplacement(provider, CLOUDFLARE_ACCOUNT_ID, DEPLOY_SHA, PRODUCTION_MAIL_RELAY_REPLACEMENT,
      prepared, wait);
    console.log('Exact mail relay hostname and previews disabled');
  }
  unlinkSync(intent);
}

export async function prepare(env, production, api) {
  const { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, RUNNER_TEMP: output } = env;
  const recipient = production ? env.MAIL_RELAY_RECIPIENT?.trim().toLowerCase() : stagedRecipient;
  const bearer = production ? env.MAIL_RELAY_BEARER : randomBytes(32).toString('hex');
  requireMatch(bearerPattern.test(bearer), 'Mail relay credential invalid');
  const config = relayConfig({ production, recipient, sha, account });
  let replacement;
  if (production) {
    const refresh = env.MAIL_RELAY_PHASE === 'refresh';
    const pin = refresh ? env.PRODUCTION_MAIL_RELAY_REFRESH : env.PRODUCTION_MAIL_RELAY_REPLACEMENT;
    requireMatch(!refresh || pin && !env.PRODUCTION_MAIL_RELAY_REPLACEMENT, 'Mail relay refresh pin is missing or ambiguous');
    const zone = env.PRODUCTION_ZONE_ID;
    const senderID = env.PRODUCTION_MAIL_SENDER_ID;
    requireMatch(HEX.test(zone) && (UUID.test(senderID) || HEX.test(senderID)), 'Mail relay zone or sender pin invalid');
    const [{ result: currentZone }, { result: sender }, recipients, workers] = await Promise.all([
      api('/zones/' + zone),
      api(`/zones/${zone}/email/sending/subdomains/${senderID}`),
      listing(api, `/accounts/${account}/email/routing/addresses`),
      listing(api, `/accounts/${account}/workers/workers`),
    ]);
    requireMatch(currentZone?.id === zone && currentZone.name === 'nntune.com' &&
      currentZone.account?.id === account && currentZone.status === 'active' &&
      sender?.tag === senderID && sender.name === senderDomain && sender.enabled === true &&
      sender.preview_enabled === false &&
      recipients.filter(row => row.email === recipient && row.verified).length === 1,
      'Mail relay provider preflight differs');
    const prior = await verifyReplacement(api, account, workers, pin, sha, recipient, refresh);
    if (!refresh) replacement = prior;
  }
  const { result } = await api(`/accounts/${account}/workers/subdomain`);
  requireMatch(/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(result?.subdomain), 'Workers endpoint missing');
  const endpoint = `https://${config.name}.${result.subdomain}.workers.dev`;
  for (const [file, value] of [
    ['mail-relay-config.json', config],
    ['mail-relay-secrets.json', { MAIL_RELAY_RECIPIENT: recipient, MAIL_RELAY_BEARER: bearer }],
    ['mail-relay-endpoint.json', { endpoint, name: config.name }],
  ]) {
    writeFileSync(join(output, file), JSON.stringify(value), { flag: 'wx', mode: 0o600 });
  }
  if (replacement) {
    const prepared = { account, sha, workerId: replacement.worker_id };
    writeFileSync(join(output, recoveryFile), JSON.stringify(prepared), { flag: 'wx', mode: 0o600 });
  }
}

async function verifyBindings(api, live, sha, production, recipient) {
  const { result } = await api(live.path + '/versions/' + live.version);
  const list = result?.resources?.bindings;
  requireMatch(result?.id === live.version && Array.isArray(list) && list.length === (production ? 4 : 3),
    'Mail relay version binding shape differs');
  const bindings = new Map(list.map(binding => [binding.name, binding]));
  requireMatch(bindings.get('BUILD_SHA')?.text === sha && bindings.get('MAIL_RELAY_BEARER')?.type === 'secret_text' &&
    bindings.get('MAIL_RELAY_RECIPIENT')?.type === 'secret_text' &&
    (!production || bindings.get('EMAIL')?.type === 'send_email' &&
      bindings.get('EMAIL').destination_address === recipient), 'Mail relay binding identity differs');
}

async function verifyObservability(api, path, enabled) {
  const { result } = await api(path);
  const actual = result?.observability;
  const matches = enabled
    ? Object.entries(observability).every(([key, value]) => typeof value === 'object'
      ? Object.entries(value).every(([field, setting]) => actual?.[key]?.[field] === setting)
      : actual?.[key] === value)
    : actual === null || (actual?.enabled === false &&
      actual.logs?.enabled !== true && actual.traces?.enabled !== true);
  requireMatch(matches, 'Mail relay telemetry settings differ');
}

export async function setObservability(env, api, enabled) {
  const account = env.CLOUDFLARE_ACCOUNT_ID;
  const { enabled: approved, ...target } = JSON.parse(env.PRODUCTION_MAIL_RELAY_OBSERVABILITY_PIN || '{}');
  const pin = deploymentPin(target);
  requireMatch(HEX.test(account) && approved === enabled, 'Mail relay telemetry target or mode differs');
  const base = `/accounts/${account}/workers`;
  exactWorker(await listing(api, base + '/workers'), pin.worker_id);
  const confirmLive = async () => {
    const live = await serving(api, account, name, true);
    requireMatch(live.id === pin.deployment_id && live.version === pin.version_id,
      'Mail relay telemetry deployment differs');
    return live;
  };
  const live = await confirmLive();
  const { result: version } = await api(live.path + '/versions/' + live.version);
  requireMatch(version?.id === live.version &&
    version.resources?.bindings?.some(binding => binding.name === 'BUILD_SHA' && binding.text === pin.build_sha),
  'Mail relay telemetry build differs');
  await api(live.path + '/script-settings', 'PATCH', {
    observability: enabled ? observability : disabledObservability,
  });
  await verifyObservability(api, live.path + '/settings', enabled);
  await confirmLive();
  console.log(`Verified mail relay telemetry ${enabled ? 'enabled' : 'disabled'} on ${live.version}`);
}

async function verify(env, production, api) {
  const { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, RUNNER_TEMP: output } = env;
  const { endpoint, name: worker } = JSON.parse(readFileSync(join(output, 'mail-relay-endpoint.json')));
  const { MAIL_RELAY_RECIPIENT: recipient, MAIL_RELAY_BEARER: bearer } =
    JSON.parse(readFileSync(join(output, 'mail-relay-secrets.json')));
  const live = await serving(api, account, worker, true);
  if (production) {
    const raw = env.MAIL_RELAY_PHASE === 'refresh'
      ? env.PRODUCTION_MAIL_RELAY_REFRESH : env.PRODUCTION_MAIL_RELAY_REPLACEMENT;
    const pin = recoveryPin(raw, sha);
    if (pin) {
      exactWorker(await listing(api, `/accounts/${account}/workers/workers`), pin.worker_id);
      requireMatch(live.id !== pin.deployment_id && live.version !== pin.version_id,
        'Mail relay recovery did not publish a new version');
    }
  }
  await verifyBindings(api, live, sha, production, recipient);
  await verifyObservability(api, live.path + '/settings', true);
  const auth = { Authorization: 'Bearer ' + bearer };
  const get = (headers = {}) => fetch(endpoint + '/healthz', {
    headers, redirect: 'error', signal: AbortSignal.timeout(5_000),
  });
  let proved = false;
  for (let attempt = 0; attempt < 8; attempt += 1) {
    const liveCheck = await get(auth).catch(() => null);
    if (liveCheck?.status === 204 && liveCheck.headers.get('x-build-sha') === sha &&
      liveCheck.headers.get('x-mail-binding') === (production ? 'present' : 'absent')) {
      proved = true;
      break;
    }
    if (attempt < 7) await setTimeout(3_000);
  }
  const rejected = await get();
  requireMatch(proved && rejected.status === 401, 'Mail relay endpoint did not prove exact authenticated build');
  if (env.MAIL_RELAY_PHASE === 'refresh' || env.MAIL_RELAY_PHASE === 'qualify-refresh') {
    const errorRef = rejected.headers.get('x-request-id');
    const healthy = await get(auth);
    const successRef = healthy.headers.get('x-request-id');
    requireMatch(/^[a-f0-9]{16}$/.test(errorRef) && /^[a-f0-9]{16}$/.test(successRef) &&
      errorRef !== successRef && healthy.status === 204 && healthy.headers.get('x-build-sha') === sha &&
      (await rejected.json()).request_id === errorRef, 'Mail relay request references disagree');
    console.log(`Mail relay 204 reference ${successRef}; 401 reference ${errorRef}`);
  }
  if (!production) {
    const token = 'A'.repeat(43);
    const denied = await fetch(endpoint + '/send', {
      method: 'POST', redirect: 'error', signal: AbortSignal.timeout(5_000),
      headers: { ...auth, 'Content-Type': 'application/json' },
      body: JSON.stringify({ to: recipient, token, magic_link: 'https://nntune.com/auth/magic?token=' + token }),
    });
    requireMatch(denied.status === 503, 'Staging mail relay did not refuse delivery');
  }
  console.log(`Verified mail relay ${live.id} version ${live.version}`);
}

export async function restoreRefresh(env, api) {
  const { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, MAIL_RELAY_RECIPIENT: recipient } = env;
  const pin = recoveryPin(env.PRODUCTION_MAIL_RELAY_REFRESH, sha);
  requireMatch(pin && HEX.test(account) && SHA.test(sha) && recipient, 'Mail relay rollback pin is incomplete');
  exactWorker(await listing(api, `/accounts/${account}/workers/workers`), pin.worker_id);
  const live = await serving(api, account, name, true);
  const normalized = recipient.trim().toLowerCase();
  await verifyBindings(api, { ...live, version: pin.version_id }, pin.build_sha, true, normalized);
  if (live.version !== pin.version_id) {
    await verifyBindings(api, live, sha, true, normalized);
    // Reconcile a lost write by reading the live version before taking further action.
    await api(live.path + '/deployments', 'POST', {
      strategy: 'percentage', versions: [{ version_id: pin.version_id, percentage: 100 }],
    }).catch(() => {});
  }
  const restored = await serving(api, account, name, true);
  requireMatch(restored.version === pin.version_id, 'Mail relay rollback could not be verified');
  await verifyObservability(api, restored.path + '/settings', true);
  console.log(`Restored mail relay version ${restored.version}`);
}

if (import.meta.main) {
  try {
    const [mode, scope] = process.argv.slice(2);
    requireMatch(['prepare', 'verify', 'fence', 'restore-refresh', 'observability-on', 'observability-off'].includes(mode) &&
      ['staging', 'production'].includes(scope),
      'Unsupported mail relay release action');
    if (mode === 'fence') {
      requireMatch(scope === 'production', 'Mail relay recovery fence requires production');
      await finishPublish(process.env);
    } else {
      const api = cloudflare(process.env.CLOUDFLARE_API_TOKEN);
      if (mode === 'observability-on' || mode === 'observability-off') {
        requireMatch(scope === 'production', 'Mail relay telemetry update requires production');
        await setObservability(process.env, api, mode === 'observability-on');
      } else if (mode === 'restore-refresh') {
        requireMatch(scope === 'production', 'Mail relay refresh recovery requires production');
        await restoreRefresh(process.env, api);
      } else {
        await (mode === 'prepare' ? prepare : verify)(process.env, scope === 'production', api);
      }
    }
  } catch {
    console.error('Mail relay release check refused. Reconcile the protected target before any further dispatch.');
    process.exitCode = 1;
  }
}
