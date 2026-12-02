import { randomBytes } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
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
    observability: { enabled: false },
    vars: { BUILD_SHA: sha },
    ...(production ? { send_email: [{ name: 'EMAIL', destination_address: recipient }] } : {}),
  };
}

async function prepare(env, production, api) {
  const { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, RUNNER_TEMP: output } = env;
  const recipient = production ? env.MAIL_RELAY_RECIPIENT?.trim().toLowerCase() : stagedRecipient;
  const bearer = production ? env.MAIL_RELAY_BEARER : randomBytes(32).toString('hex');
  requireMatch(bearerPattern.test(bearer), 'Mail relay credential invalid');
  const config = relayConfig({ production, recipient, sha, account });
  if (production) {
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
      recipients.filter(row => row.email === recipient && row.verified).length === 1 &&
      !workers.some(row => row.name === name), 'Mail relay provider preflight differs');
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
}

async function verify(env, production, api) {
  const { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, RUNNER_TEMP: output } = env;
  const { endpoint, name: worker } = JSON.parse(readFileSync(join(output, 'mail-relay-endpoint.json')));
  const { MAIL_RELAY_RECIPIENT: recipient, MAIL_RELAY_BEARER: bearer } =
    JSON.parse(readFileSync(join(output, 'mail-relay-secrets.json')));
  const live = await serving(api, account, worker, true);
  const { result } = await api(live.path + '/versions/' + live.version);
  const list = result?.resources?.bindings;
  requireMatch(result?.id === live.version && Array.isArray(list) && list.length === (production ? 4 : 3),
    'Mail relay version binding shape differs');
  const bindings = new Map(list.map(binding => [binding.name, binding]));
  requireMatch(bindings.get('BUILD_SHA')?.text === sha && bindings.get('MAIL_RELAY_BEARER')?.type === 'secret_text' &&
    bindings.get('MAIL_RELAY_RECIPIENT')?.type === 'secret_text' &&
    (!production || bindings.get('EMAIL')?.type === 'send_email' &&
      bindings.get('EMAIL').destination_address === recipient), 'Mail relay binding identity differs');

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
  requireMatch(proved && (await get()).status === 401, 'Mail relay endpoint did not prove exact authenticated build');
  if (!production) {
    const token = 'A'.repeat(43);
    const denied = await fetch(endpoint + '/send', {
      method: 'POST', redirect: 'error', signal: AbortSignal.timeout(5_000),
      headers: { ...auth, 'Content-Type': 'application/json' },
      body: JSON.stringify({ to: recipient, token, magic_link: 'https://nntune.com/auth/magic?token=' + token }),
    });
    requireMatch(denied.status === 503, 'Staging mail relay did not refuse delivery');
  }
  console.log(`Verified mail relay ${live.id} version ${live.version} at ${endpoint}/send`);
}

if (import.meta.main) {
  try {
    const [mode, scope] = process.argv.slice(2);
    requireMatch(['prepare', 'verify'].includes(mode) && ['staging', 'production'].includes(scope),
      'Unsupported mail relay release action');
    const api = cloudflare(process.env.CLOUDFLARE_API_TOKEN);
    await (mode === 'prepare' ? prepare : verify)(process.env, scope === 'production', api);
  } catch {
    console.error('Mail relay release check refused. Reconcile the protected target before any further dispatch.');
    process.exitCode = 1;
  }
}
